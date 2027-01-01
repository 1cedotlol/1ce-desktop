use crate::{
    naming, rename,
    samply::{Samply, Track, Upload, MAX_AUDIO},
    scanner,
    work::{self, Kind},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};
use tauri::{ipc::Response, Manager};

#[derive(Default)]
pub struct ReviewState(Mutex<ReviewSlot>);

#[derive(Default)]
struct ReviewSlot {
    sequence: u64,
    prepared: Option<Prepared>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSelection {
    path: String,
    audio_file: Option<String>,
    project_file: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalBeat {
    folder_name: String,
    project_file: Option<String>,
    audio_files: Vec<String>,
    bpm: Option<f64>,
    needs_tempo_review: bool,
}

fn mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("mp3") {
        Some("audio/mpeg")
    } else if ext.eq_ignore_ascii_case("wav") {
        Some("audio/wav")
    } else {
        None
    }
}

fn project_audio(folder: &Path) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).map_err(|_| "Could not list the project audio")? {
        let entry = entry.map_err(|_| "Could not list the project audio")?;
        if mime(&entry.path()).is_some()
            && rename::regular(&entry.path()).is_ok_and(|meta| meta.is_file())
        {
            if let Ok(name) = entry.file_name().into_string() {
                files.push(name);
            }
        }
    }
    files.sort();
    Ok(files)
}

#[tauri::command]
pub fn inspect_review_beat(path: String) -> Result<LocalBeat, String> {
    let input = Path::new(&path);
    let audio_only = mime(input).is_some();
    let checked = if audio_only {
        audio_path(input)?
    } else {
        rename::checked_folder(input)?
    };
    let scanned = scanner::inspect_folder(&checked, naming::DEFAULT_TEMPLATE);
    let audio_files = if audio_only {
        if scanned.state != "ready" {
            return Err(scanned.detail);
        }
        scanned.audio_file.into_iter().collect()
    } else {
        project_audio(&checked)?
    };
    Ok(LocalBeat {
        folder_name: scanned.folder_name,
        project_file: scanned.project_file,
        audio_files,
        bpm: scanned.bpm,
        needs_tempo_review: scanned.needs_tempo_review,
    })
}

#[tauri::command]
pub fn preview_review_key(
    title: String,
    flp_bpm: Option<f64>,
    detected_key: String,
    template: String,
) -> Result<naming::NamePreview, String> {
    let existing_key = naming::title_key(&title).map(|(root, mode)| match mode.as_deref() {
        Some("minor") => format!("{root}m"),
        Some("major") => format!("{root}maj"),
        _ => root,
    });
    if !template.contains("{key}") {
        return Err("Add {key} to the naming template before inserting this estimate".into());
    }
    naming::confirmed_title(
        &title,
        flp_bpm,
        existing_key.as_deref().unwrap_or(&detected_key),
        &template,
    )
}

fn file_name(path: &Path) -> Result<&str, String> {
    path.file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Unsupported filename".into())
}

fn audio_path(path: &Path) -> Result<PathBuf, String> {
    if mime(path).is_none() {
        return Err("Select a WAV or MP3 file".into());
    }
    crate::render::regular_path(path, false)
}

#[derive(PartialEq, Eq)]
struct FileStamp {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}
impl FileStamp {
    fn new(path: PathBuf) -> Result<Self, String> {
        let meta = rename::regular(&path)?;
        if !meta.is_file() {
            return Err("The reviewed file is no longer available".into());
        }
        Ok(Self {
            path,
            size: meta.len(),
            modified: meta.modified().map_err(|e| e.to_string())?,
        })
    }

    fn read_audio(&self) -> Result<Vec<u8>, String> {
        if self.size == 0 || self.size > MAX_AUDIO as u64 {
            return Err("Choose a nonempty WAV or MP3 smaller than 96 MiB".into());
        }
        let mut data = Vec::with_capacity(self.size as usize);
        File::open(&self.path)
            .map_err(|_| "Could not open the selected audio")?
            .take(self.size + 1)
            .read_to_end(&mut data)
            .map_err(|_| "Could not read the selected audio")?;
        if data.len() as u64 != self.size || &Self::new(self.path.clone())? != self {
            return Err("Audio changed while reading it. Review the beat again.".into());
        }
        Ok(data)
    }
}

#[derive(PartialEq, Eq)]
struct LocalSnapshot {
    path: PathBuf,
    project: Option<FileStamp>,
    audio: Option<FileStamp>,
}

fn snapshot(input: &LocalSelection) -> Result<LocalSnapshot, String> {
    let path = Path::new(&input.path);
    if mime(path).is_some() {
        let path = audio_path(path)?;
        if input.project_file.is_some() || input.audio_file.as_deref() != Some(file_name(&path)?) {
            return Err("The selected audio changed. Review it again.".into());
        }
        return Ok(LocalSnapshot {
            audio: Some(FileStamp::new(path.clone())?),
            path,
            project: None,
        });
    }
    let path = rename::checked_folder(path)?;
    let fresh = scanner::inspect_folder(&path, naming::DEFAULT_TEMPLATE);
    if fresh.project_file != input.project_file {
        return Err("The newest FLP changed. Review the beat again.".into());
    }
    let project = fresh
        .project_file
        .map(|file| FileStamp::new(path.join(file)))
        .transpose()?;
    let audio = if let Some(file) = &input.audio_file {
        if !project_audio(&path)?.contains(file) {
            return Err("Select audio from the reviewed project folder".into());
        }
        Some(FileStamp::new(audio_path(&path.join(file))?)?)
    } else {
        None
    };
    Ok(LocalSnapshot {
        path,
        project,
        audio,
    })
}

#[tauri::command]
pub async fn play_review_audio(local: LocalSelection) -> Result<Response, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let audio = snapshot(&local)?.audio.ok_or("Choose a local audio file")?;
        Ok(Response::new(audio.read_audio()?))
    })
    .await
    .map_err(|_| "Local audio player interrupted")?
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    RenameLocal,
    RenameSamply,
    UploadSamply,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRequest {
    beat_id: String,
    revision: String,
    local: LocalSelection,
    title: String,
    operation: Operation,
    project: Option<String>,
    folder: Option<String>,
    remote: Option<Track>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    id: String,
    revision: String,
    beat_id: String,
    operation: Operation,
    before: Vec<String>,
    after: Vec<String>,
}

enum Action {
    ProjectRename(Box<rename::Plan>),
    AudioRename(PathBuf),
    SamplyRename {
        project: String,
        remote: Track,
    },
    SamplyUpload {
        project: String,
        folder: Option<String>,
        filename: String,
    },
}

struct Prepared {
    id: String,
    request: ReviewRequest,
    local: LocalSnapshot,
    action: Action,
}

fn normalized(title: &str) -> String {
    let stem = if mime(Path::new(title)).is_some() {
        Path::new(title)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(title)
    } else {
        title
    };
    stem.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn title_key(title: &str) -> String {
    let normalized = normalized(title);
    let normalized = normalized
        .strip_prefix("@0xthf ")
        .or_else(|| normalized.strip_prefix("@tofdidthat "))
        .unwrap_or(&normalized);
    naming::preview_title(normalized, None, None, "{name}")
        .map(|name| name.beat_name.to_lowercase())
        .unwrap_or_else(|_| normalized.to_owned())
}

fn blocks_upload(
    catalog: &crate::samply::Catalog,
    local: &LocalSnapshot,
    title: &str,
    folder: Option<&str>,
) -> bool {
    let matches = [
        title_key(title),
        title_key(file_name(&local.path).unwrap_or_default()),
        local.audio.as_ref().map_or_else(String::new, |audio| {
            title_key(file_name(&audio.path).unwrap_or_default())
        }),
    ];
    catalog
        .tracks
        .iter()
        .filter(|track| track.parent_id.as_deref() == folder)
        .any(|track| {
            track
                .path
                .rsplit(" / ")
                .take(if track.group == track.id { 1 } else { 2 })
                .any(|title| matches.contains(&title_key(title)))
        })
}

fn original_names(local: &LocalSnapshot) -> Result<Vec<String>, String> {
    let mut before = vec![file_name(&local.path)?.to_owned()];
    if let Some(flp) = &local.project {
        before.push(file_name(&flp.path)?.to_owned());
    }
    if let Some(audio) = local
        .audio
        .as_ref()
        .filter(|audio| audio.path != local.path)
    {
        before.push(file_name(&audio.path)?.to_owned());
    }
    Ok(before)
}

#[tauri::command]
pub async fn prepare_beat_review(
    state: tauri::State<'_, ReviewState>,
    request: ReviewRequest,
) -> Result<Preview, String> {
    // Building a new preview revokes the previous native capability immediately.
    let sequence = {
        let mut slot = state.0.lock().map_err(|_| "Beat review unavailable")?;
        slot.prepared = None;
        slot.sequence += 1;
        slot.sequence
    };
    rename::valid_name(&request.title)?;
    if request.title.chars().count() > 120
        || request.beat_id.len() > 128
        || request.revision.len() > 128
    {
        return Err("Invalid beat review request".into());
    }
    let local = snapshot(&request.local)?;
    let (action, before, after) = match request.operation {
        Operation::RenameLocal => {
            let before = original_names(&local)?;
            let mut after = Vec::new();
            let action = if let Some(flp) = &local.project {
                after.push(request.title.clone());
                after.push(format!("{}.flp", request.title));
                let audio = local
                    .audio
                    .as_ref()
                    .map(|audio| file_name(&audio.path))
                    .transpose()?;
                let plan = rename::prepare_project_review(
                    &request.local.path,
                    file_name(&flp.path)?,
                    &request.title,
                    audio,
                )?;
                if let Some(path) = plan.reviewed_audio_path() {
                    after.push(file_name(&path)?.to_owned());
                }
                Action::ProjectRename(Box::new(plan))
            } else if local
                .audio
                .as_ref()
                .is_some_and(|audio| audio.path == local.path)
            {
                let previous = local
                    .path
                    .file_stem()
                    .and_then(|value| value.to_str())
                    .unwrap_or_default();
                if naming::title_key(previous)
                    .is_some_and(|key| naming::title_key(&request.title) != Some(key))
                {
                    return Err("Preserve the key provided in the original audio title".into());
                }
                let path = local.path.with_file_name(format!(
                    "{}.{}",
                    request.title,
                    local.path.extension().unwrap().to_string_lossy()
                ));
                if local.path == path {
                    return Err("Local audio already has this name".into());
                }
                rename::absent(&path)?;
                after.push(file_name(&path)?.to_owned());
                Action::AudioRename(path)
            } else {
                return Err("Choose a project with an FLP or an audio file in the queue".into());
            };
            (action, before, after)
        }
        Operation::RenameSamply => {
            let project = request
                .project
                .as_deref()
                .ok_or("Choose a Samply project")?;
            let remote = request
                .remote
                .as_ref()
                .ok_or("Choose the matching Samply beat")?;
            if remote.name == request.title {
                return Err("Samply already has this title".into());
            }
            if Samply::connect()?
                .catalog(project)
                .await?
                .latest(&remote.group)
                != Some(remote)
            {
                return Err(
                    "The latest Samply version changed. Refresh and review it again.".into(),
                );
            }
            (
                Action::SamplyRename {
                    project: project.into(),
                    remote: remote.clone(),
                },
                vec![remote.path.clone()],
                vec![request.title.clone()],
            )
        }
        Operation::UploadSamply => {
            let project = request
                .project
                .as_deref()
                .ok_or("Choose a Samply project")?;
            let audio = local
                .audio
                .as_ref()
                .ok_or("Choose the WAV or MP3 to send")?;
            let catalog = Samply::connect()?.catalog(project).await?;
            if request.remote.is_some()
                || !catalog.contains_folder(request.folder.as_deref())
                || blocks_upload(&catalog, &local, &request.title, request.folder.as_deref())
            {
                return Err("A matching beat exists or the selected Samply folder changed. Refresh the comparison.".into());
            }
            let filename = format!(
                "{}.{}",
                request.title,
                audio.path.extension().unwrap().to_string_lossy()
            );
            (
                Action::SamplyUpload {
                    project: project.into(),
                    folder: request.folder.clone(),
                    filename: filename.clone(),
                },
                vec![file_name(&audio.path)?.to_owned()],
                vec![filename],
            )
        }
    };
    let id = rename::id();
    let preview = Preview {
        id: id.clone(),
        revision: request.revision.clone(),
        beat_id: request.beat_id.clone(),
        operation: request.operation,
        before,
        after,
    };
    let mut slot = state.0.lock().map_err(|_| "Beat review unavailable")?;
    if slot.sequence != sequence {
        return Err("A newer operation replaced this review".into());
    }
    slot.prepared = Some(Prepared {
        id,
        request,
        local,
        action,
    });
    Ok(preview)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    new_path: Option<String>,
    old_audio: Option<String>,
    new_audio: Option<String>,
    new_file: Option<String>,
}

fn claim_upload(
    dir: &Path,
    project: &str,
    folder: Option<&str>,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|_| "Could not open the Samply review journal")?;
    let mut hash = Sha256::new();
    hash.update(project);
    hash.update([0]);
    hash.update(folder.unwrap_or_default());
    hash.update([0]);
    hash.update(bytes);
    let path = dir.join(format!("{:x}.upload", hash.finalize()));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            "This audio already has a send record for this destination. Check Samply before sending again."
        } else { "Could not reserve the upload in the Samply review journal" }
    })?;
    writeln!(file, "pending")
        .and_then(|_| file.sync_all())
        .map_err(|_| "Could not save the upload reservation")?;
    Ok(path)
}

#[tauri::command]
pub async fn apply_beat_review(
    app: tauri::AppHandle,
    state: tauri::State<'_, ReviewState>,
    id: String,
    revision: String,
    operation: Operation,
) -> Result<Outcome, String> {
    let prepared = {
        let mut stored = state.0.lock().map_err(|_| "Beat review unavailable")?;
        if !stored.prepared.as_ref().is_some_and(|p| {
            p.id == id && p.request.revision == revision && p.request.operation == operation
        }) {
            return Err("Review expired. Review the current operation again.".into());
        }
        stored.prepared.take().unwrap()
    };
    let local = snapshot(&prepared.request.local)?;
    if local != prepared.local {
        return Err("Local files changed after review. Review the beat again.".into());
    }
    let title = prepared.request.title;
    let mut outcome = Outcome {
        new_path: None,
        old_audio: None,
        new_audio: None,
        new_file: None,
    };
    match prepared.action {
        Action::ProjectRename(plan) => {
            let path = rename::execute_project_review(&app, &plan)?;
            outcome.new_path = Some(path);
            outcome.new_file = Some(format!("{title}.flp"));
            outcome.old_audio = local
                .audio
                .map(|audio| audio.path.to_string_lossy().into_owned());
            outcome.new_audio = plan
                .reviewed_audio_path()
                .map(|path| path.to_string_lossy().into_owned());
        }
        Action::AudioRename(path) => {
            let _reservation = crate::audio_queue::reserve(Kind::Files)?;
            rename::move_no_replace(&local.path, &path)?;
            outcome.new_path = Some(path.to_string_lossy().into_owned());
        }
        Action::SamplyRename { project, remote } => {
            let _running = work::begin(Kind::Busy)?;
            Samply::connect()?.rename(&project, &remote, &title).await?
        }
        Action::SamplyUpload {
            project,
            folder,
            filename,
        } => {
            let _running = work::begin(Kind::Samply)?;
            let api = Samply::connect()?;
            let current = api.catalog(&project).await?;
            if !current.contains_folder(folder.as_deref())
                || blocks_upload(&current, &local, &title, folder.as_deref())
            {
                return Err("A matching beat exists or the Samply destination changed. Refresh the comparison.".into());
            }
            let audio = local.audio.ok_or("Choose local audio")?;
            let mime = mime(&audio.path).ok_or("Choose a WAV or MP3 file")?;
            let bytes = tauri::async_runtime::spawn_blocking(move || audio.read_audio())
                .await
                .map_err(|_| "Reading audio was interrupted")??;
            let dir = app
                .path()
                .app_data_dir()
                .map_err(|e| e.to_string())?
                .join("samply-review");
            let journal = claim_upload(&dir, &project, folder.as_deref(), &bytes)?;
            api.upload(Upload {
                project: &project,
                parent: folder.as_deref(),
                filename: &filename,
                mime,
                bytes,
            })
            .await
            .map_err(|error| {
                format!(
                    "{error}. This attempt is reserved. Check Samply before attempting a new send."
                )
            })?;
            let mut record = OpenOptions::new().append(true).open(journal).map_err(|_| {
                "Samply accepted the audio; confirmation could not be recorded locally"
            })?;
            writeln!(record, "accepted")
                .and_then(|_| record.sync_all())
                .map_err(|_| {
                    "Samply accepted the audio; confirmation could not be recorded locally"
                })?;
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_key_keeps_the_scale_mode_and_prefers_a_key_already_in_the_title() {
        let key_name = |title: &str| {
            preview_review_key(
                title.to_owned(),
                Some(137.5),
                "Cmaj".into(),
                naming::DEFAULT_TEMPLATE.into(),
            )
            .unwrap()
            .proposed
        };
        assert_eq!(key_name("Dawn"), "Dawn 137.5 Cmaj");
        assert_eq!(key_name("Dawn 137.5 F#m"), "Dawn 137.5 F#m");
    }

    #[test]
    fn reserves_the_same_audio_only_once_per_destination() {
        let dir = std::env::temp_dir().join(format!("onece-review-{}", rename::id()));
        let path = claim_upload(&dir, "project", Some("folder"), b"test bytes").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap().trim(), "pending");
        assert!(claim_upload(&dir, "project", Some("folder"), b"test bytes").is_err());
        let other = claim_upload(&dir, "project", None, b"test bytes").unwrap();
        assert_ne!(path, other);
        fs::remove_file(path).unwrap();
        fs::remove_file(other).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
