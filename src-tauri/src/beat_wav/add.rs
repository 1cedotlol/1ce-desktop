//! Second half: puts the WAV and the stems on the beat that is on 1CE. Each step is saved before
//! and after it runs, so a new try goes on from the last finished one.
use super::*;
use crate::fl_send::{
    cloud::{audio_changed, Upload, KEPT_STEMS, PUBLISHED},
    export::WAV_LIMIT,
};
use online::Online;
use reqwest::Client;
use std::sync::atomic::Ordering;

const KEPT_WAV: &str = "The beat already had a WAV on 1CE, which was kept.";

impl Job {
    /// What the beat got on 1CE without this job stays there.
    pub(super) fn found(&mut self, beat: &Online, published: bool) {
        let ours = |file: Option<u64>, job: &Job| {
            file.is_some_and(|file| job.uploads.values().any(|upload| upload.id == file))
        };
        for (kind, file, kept) in [
            (Want::Wav, beat.wav.map(|(file, _)| file), KEPT_WAV),
            (Want::Stems, beat.stems, KEPT_STEMS),
        ] {
            if file.is_some() && ours(file, self) {
                // the answer to an earlier try got lost
                if self.open(kind) {
                    self.settle(kind, true);
                }
            } else if file.is_some() {
                self.leave(kind, kept);
            }
        }
        if published {
            self.leave(Want::Stems, PUBLISHED);
        }
    }
}

pub(super) fn run(shared: &Shared, outside: &dyn Outside) {
    let client = cloud::client();
    loop {
        let id = shared.wait_for(|job| job.due(true));
        let _running = work::turn(work::Kind::Upload);
        one(shared, outside, &client, &id);
    }
}

/// One try of one job, until it is done, waits for the internet or needs a person.
pub(super) fn one(shared: &Shared, outside: &dyn Outside, client: &Client, id: &str) {
    let taken = shared.change(id, |job| {
        if !job.due(true) {
            return Err(Fail::Cancelled);
        }
        if job.state == State::Waiting {
            job.enter(State::Uploading, "Trying again");
        }
        Ok(())
    });
    let adding = Adding {
        shared,
        outside,
        client,
        id,
    };
    let result = taken.and_then(|_| adding.all());
    shared.settle(id, |job| match result {
        // cancelled meanwhile: the job already says so
        _ if !job.due(true) => {}
        Ok(()) => job.done(),
        Err(fail) => job.stopped(fail),
    });
    make::clean(shared, id);
}

struct Adding<'a> {
    shared: &'a Shared,
    outside: &'a dyn Outside,
    client: &'a Client,
    id: &'a str,
}
impl Adding<'_> {
    fn job(&self) -> Result<Job, Fail> {
        self.shared.get(self.id).map_err(Fail::from)
    }
    /// Saves something about this try. Refused when the job was cancelled meanwhile.
    fn note(&self, edit: impl FnOnce(&mut Job)) -> Result<Job, Fail> {
        self.shared.change(self.id, |job| {
            if job.state != State::Uploading {
                return Err(Fail::Cancelled);
            }
            edit(job);
            Ok(())
        })
    }
    /// Saves a finished step.
    fn step(&self, edit: impl FnOnce(&mut Job)) -> Result<Job, Fail> {
        self.note(|job| {
            edit(job);
            job.attempts = 0;
        })
    }

    fn all(&self) -> Result<(), Fail> {
        self.keep()?;
        signed_in(
            self.client,
            self.outside,
            || Ok(self.job()?.steps_done()),
            || {
                self.note(|job| {
                    job.uploads.clear();
                    job.enter(State::Uploading, "Checking the files again");
                })
                .map(|_| ())
            },
            |cloud, account| {
                self.account(account)?;
                self.steps(cloud)
            },
        )
    }

    /// The WAV with the title of the beat stays on this PC, whatever happens to the upload.
    fn keep(&self) -> Result<(), Fail> {
        let job = self.job()?;
        let Some(sha) = job.part(Want::Wav).and_then(|part| part.sha256.as_ref()) else {
            return Err(gone());
        };
        if job.file.is_some() || !job.wants.contains(&Want::Wav) {
            return Ok(());
        }
        let made = self.shared.work(self.id, Want::Wav.file())?;
        if !made.is_file() {
            return Err(gone());
        }
        let wavs = self.outside.wavs()?;
        let saved = wavs.keep(&job.beat.id, &job.beat.title, &made, sha);
        let full = "Could not keep the WAV on this PC. Check the free space.";
        let saved = saved.map_err(|_| Fail::coded("disk", full))?;
        self.note(|job| job.file = Some(saved.path)).map(|_| ())
    }

    /// The numbers of the files mean nothing in another 1CE account.
    fn account(&self, account: &str) -> Result<(), Fail> {
        if self.job()?.account.as_deref() == Some(account) {
            return Ok(());
        }
        self.note(|job| {
            job.account = Some(account.into());
            job.uploads.clear();
        })
        .map(|_| ())
    }

    fn steps(&self, cloud: &Cloud) -> Result<(), Fail> {
        let beat = online::row(cloud, &self.job()?.beat.id)?;
        let print = online::fingerprint(cloud, &beat)?;
        let job = self.note(|job| job.found(&beat, print.is_none()))?;
        let audio = job.audio.as_ref().ok_or_else(audio_changed)?;
        if audio.id != beat.audio || print.is_some_and(|print| print != audio.sha256) {
            return Err(audio_changed());
        }
        if job.open(Want::Wav) {
            if job.part(Want::Wav).is_some_and(|wav| wav.size > WAV_LIMIT) {
                let large = "The WAV is over 150 MB, the limit of 1CE, so it stays on this PC.";
                self.step(|job| job.leave(Want::Wav, large))?;
            } else {
                let (wav, sha) = self.upload(cloud, &job, Want::Wav)?;
                self.say("Adding the WAV to the beat")?;
                let added = block_on(cloud.attach_wav(beat.audio, wav))?;
                if added {
                    self.outside.wavs()?.uploaded(&beat.id, &sha, wav);
                }
                self.end(Want::Wav, added, KEPT_WAV)?;
            }
        }
        if job.open(Want::Stems) {
            let (stems, sha) = self.upload(cloud, &job, Want::Stems)?;
            self.say("Adding the stems to the beat")?;
            let track_type = beat.track_type.as_deref();
            let audio = (beat.audio, audio.sha256.as_str());
            let added = cloud.attach_stems(&beat.id, track_type, audio, (stems, &sha));
            let added = block_on(added)?;
            self.end(Want::Stems, added, KEPT_STEMS)?;
        }
        Ok(())
    }
    fn say(&self, message: &str) -> Result<(), Fail> {
        self.note(|job| job.enter(State::Uploading, message))
            .map(|_| ())
    }
    fn end(&self, kind: Want, added: bool, kept: &str) -> Result<(), Fail> {
        self.step(|job| {
            if added {
                job.settle(kind, true);
            } else {
                job.leave(kind, kept);
            }
        })
        .map(|_| ())
    }

    /// Uploads one file, or goes on with an upload that already started. Gives its number and
    /// its checksum.
    fn upload(&self, cloud: &Cloud, job: &Job, kind: Want) -> Result<(u64, String), Fail> {
        let part = job.part(kind).ok_or_else(gone)?;
        if let Some(sha) = &part.sha256 {
            match job.uploads.get(sha) {
                Some(upload) if upload.ready => return Ok((upload.id, sha.clone())),
                Some(upload) => {
                    if let Some(file) = block_on(cloud.complete(upload.id, true))? {
                        self.uploaded(sha, file, true)?;
                        return Ok((file, sha.clone()));
                    }
                }
                None => {}
            }
        }
        let made = self.shared.work(self.id, kind.file())?;
        let (asset, ending) = match kind {
            Want::Wav => ("audio", ".wav"),
            Want::Stems => ("stems", " stems.zip"),
        };
        let asset = block_on(crate::desktop_upload::asset(&made.to_string_lossy(), asset));
        let mut asset = asset.map_err(|_| gone())?;
        let sha = asset.metadata.sha256.clone();
        if part.sha256.as_ref().is_some_and(|saved| *saved != sha) {
            return Err(gone());
        }
        asset.metadata.name = files::name(&job.beat.title, ending);
        let live = self
            .note(|job| {
                job.message = "Uploading to 1CE".into();
                job.live.file = Some(kind);
                job.live.sent.store(0, Ordering::Relaxed);
                if let Some(saved) = job.parts.iter_mut().find(|saved| saved.kind == kind) {
                    saved.sha256 = Some(sha.clone());
                }
            })?
            .live;
        let save = |file, ready| self.uploaded(&sha, file, ready);
        let file = block_on(cloud.upload(asset, &live.sent, &live.stop, save))?;
        Ok((file, sha))
    }
    fn uploaded(&self, sha: &str, id: u64, ready: bool) -> Result<(), Fail> {
        let edit = |job: &mut Job| {
            job.uploads.insert(sha.into(), Upload { id, ready });
        };
        if ready {
            self.step(edit)?;
        } else {
            self.note(edit)?;
        }
        Ok(())
    }
}

fn gone() -> Fail {
    let gone = "The exported files are not on this PC anymore, or they changed. Try again.";
    Fail::coded("file_gone", gone)
}
