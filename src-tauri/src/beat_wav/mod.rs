//! WAV and stems for the beats that 1CE has only as MP3: finds the FL Studio project of each beat,
//! renders it on the hidden desktop, checks that it is the same beat and adds the files to that
//! beat. The project folder is only read, and nothing on 1CE is replaced.
mod add;
mod compare;
pub(crate) mod files;
mod find;
mod job;
mod make;
pub(crate) mod online;
#[cfg(test)]
mod tests;

use crate::{
    desktop_upload::StudioAccess,
    fl_send::cloud::{self, ask, signed_in, Cloud, Fail, SignIn},
    job_store::{Refused, Store, Stored},
    render::{
        finalize::{self, AttemptAudio},
        private, ExportState,
    },
    work,
};
use compare::Check;
use files::Wavs;
use find::{Match, Wanted};
use job::{Beat, Job, Project, State, Want};
use reqwest::{Method, Url};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};
use tauri::{
    async_runtime::{block_on, spawn_blocking},
    AppHandle, Manager,
};

type Shared = Store<Job>;
/// As many as a pack has.
const MOST: usize = 100;
const MISSING: &str = "There is no FL Studio project with that name in this folder.";

/// The rest of the app, as the two workers see it. Tests put a stand-in here.
trait Outside: SignIn + Send + Sync {
    /// An export, a delivery or a key analysis runs.
    fn busy(&self) -> bool;
    fn fl_ready(&self) -> Result<(), String>;
    fn render(
        &self,
        project: &Path,
        stems: bool,
        stop: &AtomicBool,
        on_stage: &dyn Fn(&str),
    ) -> Result<PathBuf, String>;
    fn audio(&self, attempt: &Path) -> Result<Vec<AttemptAudio>, String>;
    fn forget(&self, attempt: &Path);
    /// Free bytes on the disk of the renders.
    fn free(&self) -> Option<u64>;
    fn wavs(&self) -> Result<Wavs, Refused>;
    /// The project folders of this PC, newest first.
    fn projects(&self) -> Result<Vec<PathBuf>, Fail>;
}

struct App(AppHandle);
impl SignIn for App {
    fn access(&self, old: Option<&str>) -> Result<StudioAccess, String> {
        self.0.access(old)
    }
    fn signed_url(&self) -> fn(&str) -> Result<Url, String> {
        self.0.signed_url()
    }
}
impl Outside for App {
    fn busy(&self) -> bool {
        crate::audio_queue::busy() || self.0.state::<ExportState>().snapshot().1
    }
    fn fl_ready(&self) -> Result<(), String> {
        let config = crate::render::get_export_config(self.0.clone())?;
        private::ready(&config).map(|_| ())
    }
    fn render(
        &self,
        project: &Path,
        stems: bool,
        stop: &AtomicBool,
        on_stage: &dyn Fn(&str),
    ) -> Result<PathBuf, String> {
        let config = crate::render::get_export_config(self.0.clone())?;
        let exports = self.0.state::<ExportState>();
        private::render(&config, &exports, project, stems, stop, on_stage)
    }
    fn audio(&self, attempt: &Path) -> Result<Vec<AttemptAudio>, String> {
        finalize::attempt_audio(attempt)
    }
    fn forget(&self, attempt: &Path) {
        private::remove(attempt)
    }
    fn free(&self) -> Option<u64> {
        private::free()
    }
    fn wavs(&self) -> Result<Wavs, Refused> {
        wavs()
    }
    fn projects(&self) -> Result<Vec<PathBuf>, Fail> {
        let route = "/api/app/projetos";
        let list = block_on(crate::fl_send::studio(&self.0, Method::GET, route, None))?;
        let rows = list.get("projetos").and_then(Value::as_array);
        let folder = |row: &Value| Some(PathBuf::from(row.get("pasta")?.as_str()?));
        Ok(rows.into_iter().flatten().filter_map(folder).collect())
    }
}

/// Where the finished WAV files stay on this PC.
pub(crate) fn wavs() -> Result<Wavs, Refused> {
    let data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let data = data.ok_or_else(|| Refused::new("disk", "This PC has no folder for app data."))?;
    Ok(Wavs(data.join("1ce-desktop").join("wavs")))
}

#[derive(Default)]
pub struct BeatWavs(Arc<Shared>);

/// Loads the saved jobs and starts the two workers: one renders and checks, one uploads.
pub fn start(app: &AppHandle) {
    let shared = app.state::<BeatWavs>().0.clone();
    let Ok(data) = app.path().app_data_dir() else {
        return;
    };
    private::sweep();
    if shared.load(data.join("beat-wavs")).is_err() {
        return;
    }
    let (jobs, outside) = (shared.clone(), App(app.clone()));
    let _ = std::thread::Builder::new()
        .name("1ce-wav-export".into())
        .spawn(move || make::run(&jobs, &outside));
    let outside = App(app.clone());
    let _ = std::thread::Builder::new()
        .name("1ce-wav-add".into())
        .spawn(move || add::run(&shared, &outside));
}

/// A beat on 1CE and what it still needs.
struct Seen {
    beat: online::Online,
    wav_audio: bool,
    size: u64,
    print: Option<String>,
    needs: Vec<Want>,
}
fn see(cloud: &Cloud, items: &online::Items, beat: online::Online) -> Result<Seen, Fail> {
    let (wav_audio, size) = items.audio(cloud, &beat)?;
    let mut needs = Vec::new();
    if !wav_audio && beat.wav.is_none() {
        needs.push(Want::Wav);
    }
    if beat.stems.is_none() {
        needs.push(Want::Stems);
    }
    let mut print = None;
    if !needs.is_empty() {
        print = online::fingerprint(cloud, &beat)?;
        if print.is_none() {
            // published: 1CE does not take stems for it
            needs.retain(|want| *want == Want::Wav);
        }
    }
    Ok(Seen {
        beat,
        wav_audio,
        size,
        print,
        needs,
    })
}

enum From {
    Pack(String),
    Beats(Vec<String>),
}
fn scan(shared: &Shared, outside: &dyn Outside, from: From) -> Result<Value, Refused> {
    let (pack, seen) = ask(outside, |cloud| {
        let items = online::items(cloud)?;
        let (pack, beats) = match &from {
            From::Pack(id) => {
                let title = items.pack_title(id);
                (json!({"id": id, "title": title}), online::pack(cloud, id)?)
            }
            From::Beats(ids) => {
                let rows = online::each(ids, |id| online::found(online::row(cloud, id)))?;
                (Value::Null, rows.into_iter().flatten().collect())
            }
        };
        let seen = online::each(&beats, |beat| see(cloud, &items, beat.clone()))?;
        Ok((pack, seen))
    })?;
    let wanted: Vec<_> = seen
        .iter()
        .map(|seen| Wanted {
            title: seen.beat.title.clone(),
            audio: seen.print.clone().map(|print| (seen.size, print)),
        })
        .collect();
    let found = find::find(&outside.projects()?, &wanted);
    let wavs = outside.wavs()?;
    let jobs = shared.list();
    let tracks: Vec<_> = seen
        .iter()
        .zip(found)
        .map(|(seen, found)| {
            let id = &seen.beat.id;
            let running = jobs.iter().find(|job| job.beat.id == *id && !job.ended());
            let (project, how) = match found {
                Some((project, Match::Audio)) => (Some(project), "audio"),
                Some((project, Match::Title)) => (Some(project), "title"),
                None => (None, "none"),
            };
            json!({
                "beatId": id, "title": seen.beat.title,
                "audio": if seen.wav_audio { "wav" } else { "mp3" },
                "hasWav": seen.beat.wav.is_some(), "hasStems": seen.beat.stems.is_some(),
                "needs": seen.needs, "onThisPc": wavs.find(id).is_some(),
                "project": project, "match": how, "jobId": running.map(|job| &job.id),
            })
        })
        .collect();
    Ok(json!({"pack": pack, "tracks": tracks}))
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Item {
    beat_id: String,
    folder: String,
    expected_file: String,
}
/// The project that the person chose, when it still is the one that the screen showed.
fn chosen(folder: &str, file: Option<&str>) -> Result<Project, Refused> {
    let project = find::project(Path::new(folder));
    let same = |project: &Project| {
        file.is_none_or(|file| file.to_lowercase() == project.expected_file.to_lowercase())
    };
    let project = project.filter(same);
    project.ok_or_else(|| Refused::new("project_missing", MISSING))
}

fn begin(
    shared: &Shared,
    outside: &dyn Outside,
    items: Vec<Item>,
    stems: bool,
) -> Result<Value, Refused> {
    outside
        .fl_ready()
        .map_err(|error| Refused::new("fl_missing", error))?;
    let seen = ask(outside, |cloud| {
        let known = online::items(cloud)?;
        online::each(&items, |item| {
            let beat = online::found(online::row(cloud, &item.beat_id))?;
            beat.map(|beat| see(cloud, &known, beat)).transpose()
        })
    })?;
    let (mut jobs, mut refused) = (Vec::new(), Vec::new());
    for (item, seen) in items.iter().zip(seen) {
        let started = seen
            .ok_or_else(|| Refused::new("beat_gone", online::GONE))
            .and_then(|seen| {
                let project = chosen(&item.folder, Some(&item.expected_file))?;
                let mut wants = seen.needs;
                wants.retain(|want| stems || *want == Want::Wav);
                if wants.is_empty() {
                    let nothing = "This beat already has everything on 1CE.";
                    return Err(Refused::new("nothing_needed", nothing));
                }
                let beat = Beat {
                    id: seen.beat.id,
                    title: seen.beat.title,
                };
                shared.add(Job::new(beat, project, wants)?)
            });
        match started {
            Ok(job) => jobs.push(job.view()),
            Err(why) => {
                refused.push(json!({"beatId": item.beat_id, "code": why.code, "error": why.error}))
            }
        }
    }
    Ok(json!({"jobs": jobs, "refused": refused}))
}

fn views(shared: &Shared) -> Value {
    json!({"jobs": shared.list().iter().map(Job::view).collect::<Vec<_>>()})
}
fn some<T>(list: &[T]) -> Result<(), Refused> {
    match list.len() {
        1..=MOST => Ok(()),
        0 => Err(Refused::new("nothing_needed", "Choose at least one beat.")),
        _ => Err(Refused::new(
            "too_many",
            "Choose up to 100 beats at a time.",
        )),
    }
}
/// Files and answers of 1CE take a while: away from the threads of the screen.
async fn slowly(
    app: AppHandle,
    work: impl FnOnce(&Shared, &dyn Outside) -> Result<Value, Refused> + Send + 'static,
) -> Result<Value, Refused> {
    let shared = app.state::<BeatWavs>().0.clone();
    let done = spawn_blocking(move || work(&shared, &App(app))).await;
    done.unwrap_or_else(|_| Err(Refused::new("failed", "This did not work. Try again.")))
}

#[tauri::command]
pub(crate) async fn beat_wav_scan(
    app: AppHandle,
    pack_id: Option<String>,
    beat_ids: Option<Vec<String>>,
) -> Result<Value, Refused> {
    let from = match (pack_id, beat_ids) {
        (Some(pack), None) => From::Pack(pack),
        (_, beats) => {
            let beats = beats.unwrap_or_default();
            some(&beats)?;
            From::Beats(beats)
        }
    };
    slowly(app, move |shared, outside| scan(shared, outside, from)).await
}

#[tauri::command]
pub(crate) async fn beat_wav_start(
    app: AppHandle,
    items: Vec<Item>,
    stems: bool,
) -> Result<Value, Refused> {
    some(&items)?;
    slowly(app, move |shared, outside| {
        begin(shared, outside, items, stems)
    })
    .await
}

#[tauri::command(async)]
pub(crate) fn beat_wav_list(state: tauri::State<BeatWavs>) -> Value {
    views(&state.0)
}

#[tauri::command(async)]
pub(crate) fn beat_wav_retry(
    state: tauri::State<BeatWavs>,
    id: String,
    folder: Option<String>,
    expected_file: Option<String>,
) -> Result<Value, Refused> {
    let project = match folder {
        Some(folder) => Some(chosen(&folder, expected_file.as_deref())?),
        None => None,
    };
    Ok(state.0.change(&id, |job| job.retry(project))?.view())
}

#[tauri::command(async)]
pub(crate) fn beat_wav_use(state: tauri::State<BeatWavs>, id: String) -> Result<Value, Refused> {
    Ok(state.0.change(&id, Job::accept)?.view())
}

#[tauri::command(async)]
pub(crate) fn beat_wav_cancel(state: tauri::State<BeatWavs>, id: String) -> Result<Value, Refused> {
    let job = state.0.change(&id, Job::cancel)?;
    make::clean(&state.0, &id);
    Ok(job.view())
}

#[tauri::command(async)]
pub(crate) fn beat_wav_remove(state: tauri::State<BeatWavs>, id: String) -> Result<Value, Refused> {
    state.0.remove(&id)?;
    Ok(views(&state.0))
}
