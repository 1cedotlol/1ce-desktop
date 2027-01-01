//! The one way a beat goes to 1CE from the Export tab, the beat review and the connected apps
//! (Claude, ChatGPT). It makes the same requests as Send from FL, tries again by itself when the
//! connection drops or 1CE is busy, and keeps a record of the files that are already there.
use crate::{
    desktop_upload::{asset, Asset},
    fl_send::{
        cloud::{signed_in, Cloud, Fail, SignIn},
        export::{pack_stems, stem_name, WAV_LIMIT},
        stems_zip,
    },
    render::finalize::{attempt_audio, AttemptAudio, Receipt},
};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    fs,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
    time::Duration,
};
use tauri::{async_runtime::block_on, AppHandle, Manager};

/// The seconds between tries in a row without a finished file.
const WAITS: [u64; 4] = [2, 5, 15, 30];
/// A longer pause that 1CE asks for is not waited out: the user gets the time instead.
const LONGEST: u64 = 90;

const STEMS_TOO_LARGE: &str =
    "The stems are over 250 MB, the limit of 1CE, so only the audio was uploaded.";
const STEMS_LOST: &str = "The app has no copy of the stems anymore, so only the audio was uploaded. Export this beat again to send them.";

/// What the upload ended as.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Uploaded {
    pub(crate) id: String,
    /// 1CE had this beat before.
    pub(crate) reused: bool,
    /// The stems of this upload are on the beat.
    pub(crate) stems: bool,
    /// Why the stems of this export are not on the beat.
    pub(crate) note: Option<String>,
}

struct Item {
    kind: &'static str,
    path: PathBuf,
    /// The name on 1CE. None: the name of the file.
    name: Option<String>,
    /// What the export wrote. Another file in its place does not go up.
    sha256: Option<String>,
}

/// The files of one beat, ready to go up.
pub(crate) struct Files {
    title: String,
    audio: Item,
    stems: Option<Item>,
    note: Option<String>,
    /// The ZIP of the stems, which goes away with the upload.
    _zip: Option<tempfile::TempDir>,
}

impl Files {
    fn new(title: &str, audio: Item) -> Result<Self, String> {
        let title = title.trim();
        if !(1..=180).contains(&title.encode_utf16().count()) || title.chars().any(char::is_control)
        {
            return Err("The beat title needs 1 to 180 characters.".into());
        }
        Ok(Files {
            title: title.into(),
            audio,
            stems: None,
            note: None,
            _zip: None,
        })
    }

    /// Files that the user picked.
    pub(crate) fn picked(title: &str, audio: &str, stems: Option<&str>) -> Result<Self, String> {
        let item = |kind, path: &str| Item {
            kind,
            path: path.into(),
            name: None,
            sha256: None,
        };
        let mut files = Files::new(title, item("audio", audio))?;
        files.stems = stems.map(|path| item("stems", path));
        Ok(files)
    }

    /// The files of a finished export. They come from its private copies, as in Send from FL:
    /// moving or renaming the delivered files later breaks nothing, and the stems are all there.
    pub(crate) fn delivered(title: &str, receipt: &Receipt) -> Result<Self, String> {
        if !receipt.upload_ready {
            return Err("This export is not ready for the upload. Export the beat again.".into());
        }
        let attempt = receipt.manifest.parent().unwrap_or(Path::new(""));
        match attempt_audio(attempt) {
            Ok(audio) => Files::exported(title, attempt, audio),
            Err(_) => Files::named(title, receipt),
        }
    }

    fn exported(title: &str, attempt: &Path, audio: Vec<AttemptAudio>) -> Result<Self, String> {
        let master = ["master.mp3", "master_Master.wav", "master.wav"];
        let master = master
            .iter()
            .find_map(|name| audio.iter().find(|file| file.file == *name));
        let master = master.ok_or("This export has no audio to upload. Export the beat again.")?;
        let name = crate::naming::file_name(title.trim());
        let ending = if master.file.ends_with(".mp3") {
            "mp3"
        } else {
            "wav"
        };
        if ending == "wav" && master.bytes > WAV_LIMIT {
            return Err("The WAV is over 150 MB, the limit of 1CE. Export the beat as MP3 to upload it.".into());
        }
        let item = Item {
            kind: "audio",
            path: attempt.join(&master.file),
            name: Some(format!("{name}.{ending}")),
            sha256: Some(master.sha256.clone()),
        };
        let mut files = Files::new(title, item)?;
        if !audio.iter().any(|file| stem_name(&file.file).is_some()) {
            return Ok(files);
        }
        let folder = tempfile::tempdir()
            .map_err(|_| "Could not pack the stems on this PC. Check the free space.")?;
        let zip = folder.path().join("stems.zip");
        match pack_stems(audio, attempt, &zip, &AtomicBool::new(false)) {
            Ok(_) => {
                files.stems = Some(Item {
                    kind: "stems",
                    path: zip,
                    name: Some(format!("{name} stems.zip")),
                    sha256: None,
                });
                files._zip = Some(folder);
            }
            Err(stems_zip::Failed::TooLarge) => files.note = Some(STEMS_TOO_LARGE.into()),
            Err(stems_zip::Failed::Other(error)) => return Err(error),
            Err(stems_zip::Failed::Cancelled) => return Err("The upload was cancelled.".into()),
        }
        Ok(files)
    }

    /// An export whose private copies are gone: the audio comes from the music folders. The stems
    /// there can be mixed with other files, so they stay, and the user is told.
    fn named(title: &str, receipt: &Receipt) -> Result<Self, String> {
        let is = |path: &Path, file: &str| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            name.to_lowercase() == file.to_lowercase()
        };
        let mut found = None;
        for ending in ["mp3", "wav"] {
            let file = format!("{}.{ending}", receipt.final_name);
            for place in &receipt.destinations {
                let inside = [place.join("stems").join(&file), place.join(&file)];
                let whole = (is(place, &file) && place.is_file()).then(|| place.clone());
                let audio = whole.or_else(|| inside.into_iter().find(|path| path.is_file()));
                found = found.or(audio);
            }
        }
        let path = found.ok_or("The exported audio is not on this PC anymore. Export it again.")?;
        let mut files = Files::new(
            title,
            Item {
                kind: "audio",
                path,
                name: None,
                sha256: None,
            },
        )?;
        let has_stems = receipt.destinations.iter().any(|place| {
            [place.join("stems"), place.clone()]
                .iter()
                .any(|folder| holds_stems(folder, &receipt.final_name))
        });
        files.note = has_stems.then(|| STEMS_LOST.into());
        Ok(files)
    }
}

/// A folder of stems has the WAV of the beat next to the other ones, and no project.
fn holds_stems(folder: &Path, name: &str) -> bool {
    let Ok(files) = fs::read_dir(folder) else {
        return false;
    };
    let names: Vec<String> = files
        .flatten()
        .map(|file| file.file_name().to_string_lossy().to_lowercase())
        .collect();
    let master = format!("{}.wav", name.to_lowercase());
    names.contains(&master)
        && names.iter().any(|name| name.ends_with(".wav") && *name != master)
        && !names.iter().any(|name| name.ends_with(".flp"))
}

/// What is on 1CE already from an upload that stopped halfway: one small file for each audio and
/// account. Older versions of the app read and write the same one.
#[derive(Default, Deserialize, Serialize)]
struct Record {
    #[serde(default)]
    account: u64,
    audio: Option<Saved>,
    stems: Option<Saved>,
}
#[derive(Deserialize, Serialize)]
struct Saved {
    sha256: String,
    id: u64,
    ready: bool,
}
impl Record {
    /// A record that nobody can read only costs a new upload.
    fn load(path: &Path) -> Self {
        let bytes = fs::read(path).unwrap_or_default();
        serde_json::from_slice(&bytes).unwrap_or_default()
    }
    fn of(&mut self, kind: &str) -> &mut Option<Saved> {
        match kind {
            "stems" => &mut self.stems,
            _ => &mut self.audio,
        }
    }
    fn save(&self, path: &Path) -> Result<(), Fail> {
        let write = || {
            let folder = path.parent()?;
            fs::create_dir_all(folder).ok()?;
            let mut temp = tempfile::NamedTempFile::new_in(folder).ok()?;
            serde_json::to_writer(temp.as_file_mut(), self).ok()?;
            temp.as_file().sync_all().ok()?;
            temp.persist(path).ok()
        };
        let full = "Could not save the progress of the upload on this PC. Check the free space.";
        write().map(|_| ()).ok_or_else(|| Fail::stop(full))
    }
}

/// Where the records of the uploads are.
pub(crate) fn records(app: &AppHandle) -> Result<PathBuf, String> {
    let folder = app.path().app_data_dir();
    let folder = folder.map_err(|_| "The app folder is not available on this PC.")?;
    Ok(folder.join("connected-apps-uploads"))
}

/// Uploads the files and saves the private beat. Takes as long as it needs: call it from a
/// thread that can wait.
pub(crate) fn upload(
    from: &(impl SignIn + ?Sized),
    records: &Path,
    files: &Files,
) -> Result<Uploaded, String> {
    upload_with(from, records, files, |seconds| {
        std::thread::sleep(Duration::from_secs(seconds))
    })
}

fn upload_with(
    from: &(impl SignIn + ?Sized),
    records: &Path,
    files: &Files,
    wait: impl Fn(u64),
) -> Result<Uploaded, String> {
    let client = crate::desktop_upload::client()?;
    let run = Run {
        records,
        files,
        record: RefCell::default(),
        done: Cell::new(0),
        ours: Cell::new(false),
    };
    let (mut tries, mut seen) = (0, 0);
    loop {
        let result = signed_in(
            &client,
            from,
            || Ok(run.done.get()),
            || run.forget(),
            |cloud, account| run.all(cloud, account),
        );
        let (message, after) = match result {
            Ok(uploaded) => return Ok(uploaded),
            Err(Fail::Later { message, after }) => (message, after),
            Err(fail) => return Err(fail.text()),
        };
        // a finished file starts the count again; there are two at most
        let done = run.done.get().min(2);
        if done > seen {
            (tries, seen) = (0, done);
        }
        let pause = after.or(WAITS.get(tries).copied());
        match pause.filter(|pause| tries < WAITS.len() && *pause <= LONGEST) {
            Some(pause) => wait(pause.max(1)),
            None => return Err(gave_up(&message, after)),
        }
        tries += 1;
    }
}

/// The app does not go on by itself anymore, so the message says what the user can do.
fn gave_up(message: &str, after: Option<u64>) -> String {
    let message = message.trim_end_matches(" The app tries again.");
    match after.filter(|seconds| *seconds > LONGEST) {
        Some(seconds) => format!("{message} Try again in {} minutes.", seconds.div_ceil(60)),
        None if message.contains("ry again") => message.into(),
        None => format!("{message} Try again in a few minutes."),
    }
}

struct Run<'a> {
    records: &'a Path,
    files: &'a Files,
    record: RefCell<Option<PathBuf>>,
    /// How many files got ready on 1CE.
    done: Cell<usize>,
    /// A beat with this audio on 1CE can come from this upload.
    ours: Cell<bool>,
}
impl Run<'_> {
    /// 1CE lost the files: they go up again.
    fn forget(&self) -> Result<(), Fail> {
        if let Some(record) = self.record.borrow().as_ref() {
            let _ = fs::remove_file(record);
        }
        Ok(())
    }

    fn all(&self, cloud: &Cloud, account: &str) -> Result<Uploaded, Fail> {
        let audio = open(&self.files.audio)?;
        let stems = self.files.stems.as_ref().map(open).transpose()?;
        // the numbers of the files mean nothing in another 1CE account
        let account = account.chars().filter(char::is_ascii_alphanumeric);
        let account: String = account.take(32).collect();
        let record = format!("{account}-{}.json", audio.metadata.sha256);
        let record = self.records.join(record);
        *self.record.borrow_mut() = Some(record.clone());

        let (audio, audio_sha) = self.file(cloud, &record, audio)?;
        let stems = stems.map(|stems| self.file(cloud, &record, stems));
        let stems = stems.transpose()?;
        let stems_id = stems.as_ref().map(|(id, _)| *id);
        let placed = block_on(cloud.beat(&self.files.title, audio, stems_id));
        // without an answer, the beat can be there or not
        let lost = matches!(placed, Err(Fail::Later { .. }));
        let fresh = placed.as_ref().is_ok_and(|placed| !placed.reused);
        self.ours.set(self.ours.get() || lost || fresh);
        let placed = placed?;

        let mut note = self.files.note.clone();
        let mut on_beat = stems.is_some();
        if let (true, Some((stems, sha))) = (placed.reused, &stems) {
            let (audio, stems) = ((audio, audio_sha.as_str()), (*stems, sha.as_str()));
            let kept = block_on(cloud.stems_of_reused(&placed.beat, audio, stems))?;
            on_beat = kept.is_none();
            note = kept.map(str::to_owned).or(note);
        }
        Ok(Uploaded {
            id: placed.beat,
            reused: placed.reused && !self.ours.get(),
            stems: on_beat,
            note,
        })
    }

    /// The number of a file on 1CE and its checksum. Goes on with an upload that already started.
    fn file(&self, cloud: &Cloud, record: &Path, asset: Asset) -> Result<(u64, String), Fail> {
        let kind = asset.metadata.kind;
        let sha = asset.metadata.sha256.clone();
        let save = |id, ready| {
            let mut all = Record::load(record);
            *all.of(kind) = Some(Saved {
                sha256: sha.clone(),
                id,
                ready,
            });
            all.save(record)?;
            self.done.set(self.done.get() + usize::from(ready));
            Ok(())
        };
        let saved = Record::load(record).of(kind).take();
        if let Some(saved) = saved.filter(|saved| saved.sha256 == sha) {
            if saved.ready {
                return Ok((saved.id, sha));
            }
            if let Some(id) = block_on(cloud.complete(saved.id, true))? {
                save(id, true)?;
                return Ok((id, sha));
            }
        }
        let (sent, stop) = (Arc::default(), Arc::default());
        let id = block_on(cloud.upload(asset, &sent, &stop, save))?;
        Ok((id, sha))
    }
}

fn open(item: &Item) -> Result<Asset, Fail> {
    let mut asset = block_on(asset(&item.path.to_string_lossy(), item.kind))?;
    if item.sha256.as_ref().is_some_and(|sha| *sha != asset.metadata.sha256) {
        let changed = "The exported audio changed on this PC. Export the beat again.";
        return Err(Fail::stop(changed));
    }
    if let Some(name) = &item.name {
        asset.metadata.name = name.clone();
    }
    Ok(asset)
}

#[cfg(test)]
#[path = "beat_upload_tests.rs"]
pub(crate) mod tests;
