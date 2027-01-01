//! First half: the hidden export of FL Studio, and the check that its WAV is the beat on 1CE.
//! Right after a render its files become working files of the job and the private folder goes
//! away, so a job never depends on a render that the app may clean.
use super::{
    compare::Failed,
    job::{Audio, Part},
    *,
};
use crate::{
    connected_apps::busy_error,
    fl_send::{export, stems_zip},
    render::{missing, private},
};
use reqwest::Client;
use std::{sync::atomic::AtomicU64, time::Duration};

const TURN: &str = "Waiting for another export to finish";
const MISSING: &str = "The project of this beat is not in that folder anymore. Choose it again.";
const NO_WAV: &str = "FL Studio gave no WAV for this project.";
/// A render of a long project with its stems.
const SPACE: u64 = 4 << 30;
/// Renders that may wait for their upload, so that a slow connection does not fill the disk.
const AHEAD: usize = 3;

pub(super) enum Next {
    Upload,
    Review,
    /// 1CE got everything meanwhile.
    Nothing,
}

pub(super) fn run(shared: &Shared, outside: &dyn Outside) {
    let client = cloud::client();
    loop {
        let id = shared.wait_for(|job| job.due(false));
        let running = work::turn(work::Kind::Export);
        let ran = one(shared, outside, &client, &id);
        drop(running);
        if !ran {
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

/// One turn of one job. `false`: not now, try again in a moment.
pub(super) fn one(shared: &Shared, outside: &dyn Outside, client: &Client, id: &str) -> bool {
    let wait = if outside.busy() {
        Some(TURN)
    } else if shared.list().iter().filter(|job| job.sending()).count() >= AHEAD {
        Some("Waiting for the uploads of other beats")
    } else {
        None
    };
    if let Some(wait) = wait {
        shared.show(id, |job| {
            if job.state == State::Queued {
                job.message = wait.into();
            }
        });
        return false;
    }
    let making = Making {
        shared,
        outside,
        client,
        id,
    };
    let taken = shared.change(id, |job| {
        if !job.due(false) {
            return Err(Fail::Cancelled);
        }
        job.enter(State::Exporting, "Looking at the beat on 1CE");
        Ok(())
    });
    let result = taken.and_then(|_| making.all());
    let mut turn = true;
    shared.settle(id, |job| match result {
        _ if job.ended() => {}
        _ if job.stopping() => job.cancelled(),
        Ok(Next::Nothing) => job.done(),
        Ok(Next::Review) => job.review(),
        Ok(Next::Upload) => job.pass(),
        // it was not its turn
        Err(Fail::Cancelled) => {}
        Err(Fail::Later { message, .. }) if message == TURN => {
            job.enter(State::Queued, TURN);
            turn = false;
        }
        Err(fail) => job.stopped(fail),
    });
    clean(shared, id);
    turn
}

/// The working files go away with the end of the job. A failed one keeps them for the next try.
pub(super) fn clean(shared: &Shared, id: &str) {
    let over = |job: Job| matches!(job.state, State::Done | State::Cancelled);
    if shared.get(id).is_ok_and(over) {
        shared.forget_work(id);
    }
}

struct Making<'a> {
    shared: &'a Shared,
    outside: &'a dyn Outside,
    client: &'a Client,
    id: &'a str,
}
impl Making<'_> {
    fn job(&self) -> Result<Job, Fail> {
        self.shared.get(self.id).map_err(Fail::from)
    }
    fn note(&self, edit: impl FnOnce(&mut Job)) -> Result<Job, Fail> {
        self.shared.change(self.id, |job| {
            if job.stopping() {
                return Err(Fail::Cancelled);
            }
            edit(job);
            Ok(())
        })
    }
    fn say(&self, message: &str) {
        self.shared.show(self.id, |job| {
            if !job.stopping() {
                job.message = message.into();
            }
        });
    }

    fn all(&self) -> Result<Next, Fail> {
        signed_in(
            self.client,
            self.outside,
            || Ok(usize::from(self.job()?.audio.is_some())),
            || Ok(()),
            |cloud, _| self.look(cloud),
        )?;
        let mut job = self.job()?;
        if job.parts.is_empty() && !job.finished() {
            self.render(&job)?;
            job = self.job()?;
        }
        if job.finished() {
            return Ok(Next::Nothing);
        }
        self.compare()
    }

    /// What the beat still needs, and its audio to compare with.
    fn look(&self, cloud: &Cloud) -> Result<(), Fail> {
        let job = self.job()?;
        let beat = online::row(cloud, &job.beat.id)?;
        let print = online::fingerprint(cloud, &beat)?;
        let job = self.note(|job| {
            job.beat.title = beat.title.clone();
            job.found(&beat, print.is_none());
        })?;
        if job.finished() {
            return Ok(());
        }
        let to = self.shared.work(self.id, "online")?;
        let same = |audio: &Audio| audio.id == beat.audio;
        if job.audio.as_ref().is_some_and(same) && to.is_file() {
            return Ok(());
        }
        self.say("Getting the beat from 1CE");
        let sent = AtomicU64::new(0);
        let got = cloud.download(beat.audio, &to, &sent, &job.live.stop);
        let sha256 = block_on(got).map_err(|fail| match fail {
            Fail::Resend => Fail::coded("beat_gone", "1CE does not have the audio of this beat."),
            fail => fail,
        })?;
        if print.is_some_and(|print| print != sha256) {
            return Err(Fail::later("1CE sent another file. The app tries again."));
        }
        self.note(|job| {
            job.audio = Some(Audio {
                id: beat.audio,
                sha256,
            })
        })
        .map(|_| ())
    }

    fn render(&self, job: &Job) -> Result<(), Fail> {
        let project = Path::new(&job.project.folder).join(&job.project.expected_file);
        if !project.is_file() {
            return Err(Fail::coded("project_missing", MISSING));
        }
        if self.outside.free().is_some_and(|free| free < SPACE) {
            let full = "An export needs 4 GB of free space on this PC. Make space and try again.";
            return Err(Fail::coded("disk", full));
        }
        let export = |stems| {
            let show = |stage: &str| self.say(stage_text(stage));
            self.outside.render(&project, stems, &job.live.stop, &show)
        };
        let stems = job.open(Want::Stems);
        let attempt = match export(stems) {
            Err(error) if error.contains(private::NO_STEMS) && job.open(Want::Wav) => {
                self.note(|job| job.leave(Want::Stems, "FL Studio gave no stems for it."))?;
                export(false)
            }
            attempt => attempt,
        }
        .map_err(reason)?;
        let taken = self.take(&attempt);
        self.outside.forget(&attempt);
        taken
    }

    /// Makes the WAV and the stems working files of the job.
    fn take(&self, attempt: &Path) -> Result<(), Fail> {
        self.say("Getting the files ready");
        let job = self.job()?;
        let audio = self.outside.audio(attempt);
        let audio = audio.map_err(|error| Fail::coded("export_failed", export::plain(&error)))?;
        let named = |name: &str| audio.iter().find(|audio| audio.file == name);
        let master = named("master_Master.wav").or(named("master.wav"));
        let master = master.ok_or_else(|| Fail::coded("no_wav", NO_WAV))?;
        let disk = "Could not keep the WAV on this PC. Check the free space.";
        files::link(
            &attempt.join(&master.file),
            &self.shared.work(self.id, Want::Wav.file())?,
        )
        .map_err(|_| Fail::coded("disk", disk))?;
        let mut parts = vec![Part {
            kind: Want::Wav,
            size: master.bytes,
            sha256: Some(master.sha256.clone()),
        }];
        let mut left = None;
        if job.open(Want::Stems) {
            let zip = self.shared.work(self.id, Want::Stems.file())?;
            match export::pack_stems(audio, attempt, &zip, &job.live.stop) {
                Ok(size) => parts.push(Part {
                    kind: Want::Stems,
                    size,
                    sha256: None,
                }),
                Err(stems_zip::Failed::Cancelled) => return Err(Fail::Cancelled),
                Err(stems_zip::Failed::TooLarge) => {
                    left = Some("The stems are over 250 MB, the limit of 1CE.".to_owned())
                }
                Err(stems_zip::Failed::Other(error)) if job.open(Want::Wav) => left = Some(error),
                Err(stems_zip::Failed::Other(error)) => {
                    return Err(Fail::coded("export_failed", error))
                }
            }
        }
        let missing = missing::of(attempt);
        self.note(|job| {
            job.parts = parts;
            job.incomplete = missing.is_some();
            job.missing = missing;
            if let Some(left) = left {
                job.leave(Want::Stems, &left);
            }
        })
        .map(|_| ())
    }

    fn compare(&self) -> Result<Next, Fail> {
        let compared = "Comparing with the beat on 1CE";
        let job = self.note(|job| job.enter(State::Checking, compared))?;
        let made = self.shared.work(self.id, Want::Wav.file())?;
        let online = self.shared.work(self.id, "online")?;
        let check = match compare::check(&made, &online, &job.live.stop) {
            Ok(check) => Some(check),
            Err(Failed::Online) => None,
            Err(Failed::Cancelled) => return Err(Fail::Cancelled),
            Err(Failed::Made) => {
                let broken = "The app could not read the new WAV. Try again to export it again.";
                return Err(Fail::coded("export_failed", broken));
            }
        };
        let job = self.note(|job| job.check = check)?;
        Ok(match check {
            Some(check) if check.same && !job.incomplete => Next::Upload,
            _ => Next::Review,
        })
    }
}

fn stage_text(stage: &str) -> &'static str {
    match stage {
        "rendering" => "Rendering in FL Studio",
        "retrying" => "Rendering again in FL Studio",
        "validating" => "Checking the audio",
        _ => "Preparing a working copy",
    }
}

/// Why the export did not work, for the screen.
fn reason(error: String) -> Fail {
    let starts = |start: &str| error.starts_with(start);
    if busy_error(&error) {
        Fail::later(TURN)
    } else if error == private::NO_FL {
        Fail::coded("fl_missing", error)
    } else if starts("Cancelled") || starts("Export cancelled") {
        Fail::Cancelled
    } else if starts("Close FL Studio") {
        let open = "FL Studio has this project open. Close it there and try again.";
        Fail::coded("project_open", open)
    } else if error.contains("without producing the master WAV") {
        Fail::coded("no_wav", NO_WAV)
    } else {
        Fail::coded("export_failed", export::plain(&error))
    }
}
