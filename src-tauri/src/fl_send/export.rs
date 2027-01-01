//! First half: the export of the app, unchanged, and what Ygor checks after it.
use super::{
    job::{Details, KeyFrom, Part, PartKind},
    *,
};
use crate::render::missing::{self, Missing};
use std::{sync::atomic::Ordering, time::Duration};

pub(crate) const WAV_LIMIT: u64 = 150 * 1024 * 1024;

enum Halt {
    /// Another export runs: this job waits for its turn.
    Busy,
    Cancelled,
    Failed(String),
}

pub(super) fn run(shared: &Shared, outside: &dyn Outside) {
    loop {
        let id = shared.wait_for(|job| job.state == State::Queued);
        let running = work::turn(work::Kind::Export);
        let ran = one(shared, outside, &id);
        drop(running);
        if !ran {
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

/// One turn of one job. `false`: another export runs, try again in a moment.
pub(super) fn one(shared: &Shared, outside: &dyn Outside, id: &str) -> bool {
    if outside.exporting() {
        shared.show(id, |job| job.message = TURN.into());
        return false;
    }
    let taken = shared.change(id, |job| {
        if job.state != State::Queued {
            return Err(String::new());
        }
        job.enter(State::Exporting, "Preparing a working copy");
        Ok(())
    });
    let job = match taken {
        Ok(job) => job,
        // cancelled meanwhile, or this PC has no space to save the job
        Err(error) => {
            shared.settle(id, |job| {
                if job.state == State::Queued {
                    job.fail(error, false)
                }
            });
            return true;
        }
    };
    let result = match &job.attempt {
        Some(attempt) => finish_delivery(shared, outside, &job, attempt),
        None => export(shared, outside, &job),
    }
    .and_then(|attempt| review(shared, outside, &job, &attempt));
    let mut waiting = false;
    shared.settle(id, |job| match result {
        Ok(ready) => {
            job.delivered = ready.delivered;
            job.details = Some(ready.details);
            job.parts = ready.parts;
            job.note = ready.note;
            job.missing = ready.missing;
            job.to_review();
            if job.live.stop.load(Ordering::Acquire) {
                job.cancelled();
            }
        }
        Err(Halt::Cancelled) => job.cancelled(),
        Err(Halt::Busy) if !job.live.stop.load(Ordering::Acquire) => {
            job.enter(State::Queued, TURN);
            waiting = true;
        }
        Err(Halt::Busy) => job.cancelled(),
        Err(Halt::Failed(error)) => job.fail(plain(&error), false),
    });
    !waiting
}

/// The cause in plain words, without paths.
pub(crate) fn plain(error: &str) -> String {
    if error.contains("lacks checksums; re-export") || error.contains("selected now; re-export") {
        return "The exported audio or the project changed on this PC. Try again to export it again."
            .into();
    }
    crate::connected_apps::sanitize(error, &std::env::var("USERNAME").unwrap_or_default())
}

/// Runs the export and follows its row until the end.
fn export(shared: &Shared, outside: &dyn Outside, job: &Job) -> Result<PathBuf, Halt> {
    outside.start_export(job).map_err(|error| {
        if busy_error(&error) {
            Halt::Busy
        } else {
            Halt::Failed(error)
        }
    })?;
    let mut attempt = None;
    loop {
        let row = outside
            .rows()
            .into_iter()
            .find(|row| jobs::same_folder(&row.folder, &job.project.folder))
            .ok_or_else(|| Halt::Failed("The export did not finish.".into()))?;
        if let (None, Some(folder)) = (&attempt, &row.output) {
            let folder = PathBuf::from(folder);
            // from here on a retry uses this audio instead of a second render
            shared
                .change(&job.id, |job| {
                    job.attempt = Some(folder.clone());
                    Ok::<_, String>(())
                })
                .map_err(Halt::Failed)?;
            attempt = Some(folder);
        }
        if crate::connected_apps::finished(&row.state) {
            // the audio is there, and the user decides about the rest in the check
            let asks = matches!(row.state.as_str(), "key_failed" | "incomplete")
                || row.state == "delivery_failed" && row.message.contains("Key inconclusive");
            return match (row.state.as_str(), attempt) {
                ("cancelled", _) => Err(Halt::Cancelled),
                ("delivered", Some(attempt)) => Ok(attempt),
                (_, Some(attempt)) if asks => Ok(attempt),
                _ => Err(Halt::Failed(row.message)),
            };
        }
        if job.live.stop.load(Ordering::Acquire) {
            outside.cancel_export();
        } else {
            let analyzing = row.state == "analyzing";
            shared.show(&job.id, |job| {
                if !job.live.stop.load(Ordering::Acquire) {
                    job.message = stage(&row.state).into();
                }
                job.live.percent = row.key_progress.filter(|_| analyzing);
            });
        }
        std::thread::sleep(Duration::from_millis(if cfg!(test) { 5 } else { 500 }));
    }
}
fn stage(state: &str) -> &'static str {
    match state {
        "queued" | "preparing_source" => "Preparing a working copy",
        "rendering" => "Rendering in FL Studio",
        "validating" => "Checking the audio",
        "key_queued" | "analyzing" => "Finding the key",
        _ => "Saving the files on this PC",
    }
}

pub(super) fn delivery_request(job: &Job, attempt: &Path, key: &Key, source: &str) -> Request {
    Request {
        attempt: attempt.to_path_buf(),
        title: job.project.title.clone(),
        template: job.template.clone(),
        key: ReviewedKey {
            root: key.root.clone(),
            mode: key.mode.clone().unwrap_or_default(),
            confirmed: true,
            source: source.into(),
        },
    }
}

/// The key that nobody has to choose: of a delivery that started, of the title, or of Find Key.
fn known_key(outside: &dyn Outside, job: &Job, attempt: &Path) -> Option<ReviewedKey> {
    let key = |root, mode, source: &str| ReviewedKey {
        root,
        mode,
        confirmed: true,
        source: source.into(),
    };
    if let Some((started, _)) = outside.delivery(attempt) {
        return Some(started);
    }
    if let Some((root, mode)) = crate::naming::title_key(&job.project.title) {
        return Some(key(root, mode.unwrap_or_default(), "title"));
    }
    let (root, mode) = outside.detected_key(attempt)?;
    Some(key(root, mode, ""))
}

/// The audio is ready, but the named files are not all in place: goes on from there.
fn finish_delivery(
    shared: &Shared,
    outside: &dyn Outside,
    job: &Job,
    attempt: &Path,
) -> Result<PathBuf, Halt> {
    match outside.delivery(attempt) {
        Some((_, true)) => return Ok(attempt.to_path_buf()),
        // without a sound of the project, the files wait for the user
        None if missing::of(attempt).is_some() => return Ok(attempt.to_path_buf()),
        _ => {}
    }
    if let Some(known) = known_key(outside, job, attempt) {
        shared.show(&job.id, |job| job.message = stage("delivering").into());
        // the root goes as it is written: a flat in the title stays a flat on the files
        let key = Key {
            root: known.root,
            mode: Some(known.mode),
        };
        outside
            .deliver(delivery_request(job, attempt, &key, &known.source))
            .map_err(|error| {
                if busy_error(&error) {
                    Halt::Busy
                } else {
                    Halt::Failed(error)
                }
            })?;
    }
    Ok(attempt.to_path_buf())
}

struct Ready {
    delivered: bool,
    details: Details,
    parts: Vec<Part>,
    note: Option<String>,
    missing: Option<Missing>,
}

fn review(
    shared: &Shared,
    outside: &dyn Outside,
    job: &Job,
    attempt: &Path,
) -> Result<Ready, Halt> {
    shared.show(&job.id, |job| {
        job.live.percent = None;
        job.message = "Getting the files ready".into();
    });
    let known = known_key(outside, job, attempt);
    let key_from = match &known {
        Some(key) if key.source == "title" => KeyFrom::Title,
        Some(_) => KeyFrom::Detected,
        None => KeyFrom::None,
    };
    let key = known.map(|key| Key::sharp(&key.root, &key.mode));
    // the same reading of the title that named the files; the key here only fills the template
    let read = crate::naming::confirmed_title(
        &job.project.title,
        Some(job.project_bpm),
        "Cm",
        &job.template,
    )
    .map_err(Halt::Failed)?;
    let details = Details {
        name: read.beat_name,
        bpm: read.bpm.or(Some(job.project_bpm)),
        key,
        key_from,
        producer: read.producer,
    };
    let (parts, note) = parts(shared, outside, job, attempt)?;
    Ok(Ready {
        delivered: outside
            .delivery(attempt)
            .is_some_and(|(_, finished)| finished),
        details,
        parts,
        note,
        missing: missing::of(attempt),
    })
}

/// The files to upload, from the private copies of the export: moving or renaming the delivered
/// files later never breaks an upload.
fn parts(
    shared: &Shared,
    outside: &dyn Outside,
    job: &Job,
    attempt: &Path,
) -> Result<(Vec<Part>, Option<String>), Halt> {
    let audio = outside.audio(attempt).map_err(Halt::Failed)?;
    let part = |kind: PartKind, name: &str| {
        let file = audio.iter().find(|audio| audio.file == name)?;
        Some(Part {
            kind,
            path: attempt.join(name),
            size: file.bytes,
            sha256: Some(file.sha256.clone()),
        })
    };
    let missing = || Halt::Failed("The export has no MP3 to upload.".into());
    let mut parts = vec![part(PartKind::Mp3, "master.mp3").ok_or_else(missing)?];
    let mut left = Vec::new();
    let master = if job.stems {
        "master_Master.wav"
    } else {
        "master.wav"
    };
    if let Some(wav) = part(PartKind::Wav, master) {
        if wav.size > WAV_LIMIT {
            left.push("The WAV is over 150 MB, so it stays only on this PC.");
        } else {
            parts.push(wav);
        }
    }
    if job.stems {
        let zip = shared
            .work(&job.id, "zip")
            .map_err(|error| Halt::Failed(error.into()))?;
        let audio = outside.audio(attempt).map_err(Halt::Failed)?;
        match pack_stems(audio, attempt, &zip, &job.live.stop) {
            Ok(size) => parts.push(Part {
                kind: PartKind::Stems,
                path: zip,
                size,
                sha256: None,
            }),
            Err(stems_zip::Failed::TooLarge) => {
                left.push("The stems are over 250 MB, so they stay only on this PC.")
            }
            Err(stems_zip::Failed::Cancelled) => return Err(Halt::Cancelled),
            Err(stems_zip::Failed::Other(error)) => return Err(Halt::Failed(error)),
        }
    }
    let note = Some(left.join(" ")).filter(|note| !note.is_empty());
    Ok((parts, note))
}

/// The name of a stem among the files of an export: a WAV for each mixer track. The master and
/// FL's "Current" track are not stems.
pub(crate) fn stem_name(file: &str) -> Option<&str> {
    let name = file.strip_prefix("master_")?;
    let stem = name.ends_with(".wav") && !matches!(name, "Master.wav" | "Current.wav");
    stem.then_some(name)
}

/// One ZIP with the stems of an export.
pub(crate) fn pack_stems(
    audio: Vec<AttemptAudio>,
    attempt: &Path,
    zip: &Path,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<u64, stems_zip::Failed> {
    let mut stems: Vec<_> = audio
        .into_iter()
        .filter_map(|audio| {
            let name = stem_name(&audio.file)?;
            Some((name.to_owned(), attempt.join(&audio.file)))
        })
        .collect();
    stems.sort();
    if stems.is_empty() {
        let none = "FL Studio gave no stems for this project.";
        return Err(stems_zip::Failed::Other(none.into()));
    }
    stems_zip::build(&stems, zip, stems_zip::LIMIT, stop)
}
