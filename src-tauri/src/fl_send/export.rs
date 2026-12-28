//! First half: the export of the app, unchanged, and what Ygor checks after it.
use super::{
    job::{Details, KeyFrom, Part, PartKind},
    *,
};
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
        if !one(shared, outside, &id) {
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
            let no_key = row.state == "key_failed"
                || row.state == "delivery_failed" && row.message.contains("Key inconclusive");
            return match (row.state.as_str(), attempt) {
                ("cancelled", _) => Err(Halt::Cancelled),
                ("delivered", Some(attempt)) => Ok(attempt),
                (_, Some(attempt)) if no_key => Ok(attempt),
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

/// The audio is ready, but the named files are not all in place: goes on from there.
fn finish_delivery(
    shared: &Shared,
    outside: &dyn Outside,
    job: &Job,
    attempt: &Path,
) -> Result<PathBuf, Halt> {
    let key = match outside.delivery(attempt) {
        Some((_, true)) => return Ok(attempt.to_path_buf()),
        Some((key, false)) => Some((key.root, key.mode, key.source)),
        None => crate::naming::title_key(&job.project.title)
            .map(|(root, mode)| (root, mode.unwrap_or_default(), "title".into()))
            .or_else(|| {
                let (root, mode) = outside.detected_key(attempt)?;
                Some((root, mode, String::new()))
            }),
    };
    if let Some((root, mode, source)) = key {
        shared.show(&job.id, |job| job.message = stage("delivering").into());
        // the root goes as it is written: a flat in the title stays a flat on the files
        let key = Key {
            root,
            mode: Some(mode),
        };
        outside
            .deliver(delivery_request(job, attempt, &key, &source))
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
    let delivery = outside.delivery(attempt);
    let (key, key_from) = match &delivery {
        Some((key, _)) if key.source == "title" => {
            (Some(Key::sharp(&key.root, &key.mode)), KeyFrom::Title)
        }
        Some((key, _)) => (Some(Key::sharp(&key.root, &key.mode)), KeyFrom::Detected),
        None => (None, KeyFrom::None),
    };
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
        delivered: delivery.is_some_and(|(_, finished)| finished),
        details,
        parts,
        note,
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

/// One ZIP with a WAV for each mixer track. The master and FL's "Current" track are not stems.
pub(crate) fn pack_stems(
    audio: Vec<AttemptAudio>,
    attempt: &Path,
    zip: &Path,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<u64, stems_zip::Failed> {
    let mut stems: Vec<_> = audio
        .into_iter()
        .filter_map(|audio| {
            let name = audio.file.strip_prefix("master_")?;
            let stem = name.ends_with(".wav") && !matches!(name, "Master.wav" | "Current.wav");
            stem.then(|| (name.to_owned(), attempt.join(&audio.file)))
        })
        .collect();
    stems.sort();
    if stems.is_empty() {
        let none = "FL Studio gave no stems for this project.";
        return Err(stems_zip::Failed::Other(none.into()));
    }
    stems_zip::build(&stems, zip, stems_zip::LIMIT, stop)
}
