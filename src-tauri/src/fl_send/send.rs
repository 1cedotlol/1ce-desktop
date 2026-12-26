//! Second half: uploads the checked files and puts the beat where Ygor chose. Each step is saved
//! before and after it runs, so a new try goes on from the last finished one.
use super::{
    cloud::Cloud,
    job::{now, uuid, Beat, Pack, Part, PartKind, Pitch, Upload},
    *,
};
use reqwest::Client;
use std::{sync::atomic::Ordering, time::Duration};

fn due(job: &Job) -> bool {
    match job.state {
        State::Uploading | State::Placing => true,
        State::Waiting => job.retry_at.is_none_or(|at| at <= now()),
        _ => false,
    }
}

pub(super) fn run(shared: &Shared, outside: &dyn Outside) {
    let client = loop {
        match crate::desktop_upload::client() {
            Ok(client) => break client,
            Err(_) => std::thread::sleep(Duration::from_secs(30)),
        }
    };
    loop {
        let id = shared.wait_for(due);
        one(shared, outside, &client, &id);
    }
}

/// How long to wait after `attempts` tries in a row without a finished step.
fn pause(attempts: u32, after: Option<u64>) -> u64 {
    let usual = match attempts {
        0 | 1 => 30,
        2 => 60,
        3 => 120,
        4 => 300,
        5 => 600,
        _ => 900,
    };
    after.map_or(usual, |after| after.clamp(5, 3600))
}

/// One try of one job, until it is done, waits for the internet or needs a person.
pub(super) fn one(shared: &Shared, outside: &dyn Outside, client: &Client, id: &str) {
    let taken = shared.change(id, |job| {
        if !due(job) {
            return Err(Fail::Cancelled);
        }
        if job.state == State::Waiting {
            job.enter(State::Uploading, "Trying again");
        }
        Ok(())
    });
    let send = Sending {
        shared,
        outside,
        client,
        id,
    };
    let result = taken.and_then(|_| send.all());
    shared.settle(id, |job| {
        // cancelled meanwhile: the job already says so
        if !due(job) {
            return;
        }
        match result {
            Ok(()) => {
                let place = job.destination.label();
                let mut message = match job.destination.kind {
                    Kind::Library => "In your 1CE Library".to_owned(),
                    Kind::Pack => format!("In the pack {place}"),
                    Kind::Pitch => format!("Draft ready for {place}. Nothing was sent."),
                };
                if let Some(note) = &job.note {
                    message = format!("{message}. {note}").replace("..", ".");
                }
                job.enter(State::Done, message);
            }
            Err(Fail::Cancelled) => job.cancelled(),
            Err(Fail::Later { message, after }) => {
                job.attempts += 1;
                let at = now() + pause(job.attempts, after);
                job.enter(State::Waiting, message);
                job.retry_at = Some(at);
            }
            Err(Fail::Stop {
                message,
                destination,
            }) => job.fail(message, destination),
            Err(Fail::Expired | Fail::Resend) => job.fail(SIGN_IN_AGAIN.into(), false),
        }
    });
    let over = |job: Job| matches!(job.state, State::Done | State::Cancelled);
    if shared.get(id).is_ok_and(over) {
        shared.forget_zip(id);
    }
}

fn sign_in(error: String) -> Fail {
    if error == SIGN_IN {
        Fail::stop(error)
    } else if error == STUDIO {
        studio_starting()
    } else {
        Fail::later(error)
    }
}

struct Sending<'a> {
    shared: &'a Shared,
    outside: &'a dyn Outside,
    client: &'a Client,
    id: &'a str,
}
impl Sending<'_> {
    fn job(&self) -> Result<Job, Fail> {
        self.shared.get(self.id).map_err(Fail::from)
    }
    /// Saves something about this try. Refused when the job was cancelled meanwhile.
    fn note(&self, edit: impl FnOnce(&mut Job)) -> Result<Job, Fail> {
        self.shared.change(self.id, |job| {
            if !matches!(job.state, State::Uploading | State::Placing) {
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
        self.local_files()?;
        let mut access = self.outside.access(None).map_err(sign_in)?;
        let mut renewed = None;
        let mut resent = false;
        loop {
            self.account(&access.account)?;
            let cloud = Cloud {
                client: self.client.clone(),
                origin: access.api.clone(),
                token: access.token.clone(),
                signed_url: self.outside.signed_url(),
            };
            match self.steps(&cloud) {
                Err(Fail::Expired) => {
                    // a renewed sign-in that finished nothing is refused for another reason
                    let done = Some(self.job()?.steps_done());
                    if done == renewed {
                        return Err(Fail::stop(SIGN_IN_AGAIN));
                    }
                    renewed = done;
                    access = self.outside.access(Some(&access.token)).map_err(sign_in)?;
                }
                Err(Fail::Resend) if !resent => {
                    resent = true;
                    self.note(|job| {
                        job.uploads.clear();
                        job.enter(State::Uploading, "Checking the files again");
                    })?;
                }
                Err(Fail::Resend) => {
                    return Err(Fail::stop(
                        "1CE could not use the uploaded files. Try again in a few minutes.",
                    ))
                }
                result => return result,
            }
        }
    }

    /// Without a detected key, the export waited for the one that Ygor chose.
    fn local_files(&self) -> Result<(), Fail> {
        let job = self.job()?;
        let attempt = job.attempt.as_deref();
        let attempt = attempt.ok_or_else(|| Fail::stop("The export of this send is gone."))?;
        if job.delivered {
            return Ok(());
        }
        let finished = |delivery: Option<(ReviewedKey, bool)>| delivery.is_some_and(|(_, ok)| ok);
        if !finished(self.outside.delivery(attempt)) {
            let details = job.details.as_ref();
            let key = details.and_then(|details| details.key.as_ref());
            let key = key.ok_or_else(|| Fail::stop("Choose the key first."))?;
            self.note(|job| job.message = "Saving the files on this PC".into())?;
            let request = export::delivery_request(&job, attempt, key, "");
            self.outside.deliver(request).map_err(|error| {
                if busy_error(&error) {
                    Fail::Later {
                        message: TURN.into(),
                        after: Some(10),
                    }
                } else {
                    Fail::stop(export::plain(&error))
                }
            })?;
        }
        self.step(|job| job.delivered = true).map(|_| ())
    }

    /// Files, packs and links of one 1CE account mean nothing in another one.
    fn account(&self, account: &str) -> Result<(), Fail> {
        let job = self.job()?;
        if job.account.as_deref() == Some(account) {
            return Ok(());
        }
        if job.account.is_some() && job.beat.is_some() {
            return Err(Fail::stop(
                "This send started with another 1CE account. Sign in with that account and try again.",
            ));
        }
        self.note(|job| {
            job.account = Some(account.into());
            job.uploads.clear();
            job.new_pack = None;
            job.beat_asked = false;
            job.link = None;
        })
        .map(|_| ())
    }

    fn steps(&self, cloud: &Cloud) -> Result<(), Fail> {
        let job = self.job()?;
        let details = job.details.as_ref();
        let details = details.ok_or_else(|| Fail::stop("Check the details first."))?;
        let title = details.title(&job.template)?;
        let (mut mp3, mut wav, mut stems) = (0, None, None);
        for part in &job.parts {
            let file = self.upload(cloud, &job, part, &title)?;
            match part.kind {
                PartKind::Mp3 => mp3 = file,
                PartKind::Wav => wav = Some(file),
                PartKind::Stems => stems = Some(file),
            }
        }
        let place = job.destination.label();
        let kind = job.destination.kind;
        if let (Kind::Pitch, None) = (kind, &job.pitch) {
            // asked before anything is created: this person may be archived by now
            let body = json!({"contato": job.destination.contact});
            self.outside.studio(CONTACT, &body)?;
        }
        // from here on a cancel would leave the beat halfway
        let message = match kind {
            Kind::Pack => format!("Adding the beat to {place}"),
            _ => "Creating the beat".into(),
        };
        self.note(|job| job.enter(State::Placing, message))?;
        if kind == Kind::Pack {
            self.pack(cloud, &job, &title, mp3, stems)?;
        } else if job.beat.is_none() {
            let asked = self.ask()?;
            let placed = block_on(cloud.beat(&title, mp3, stems))?;
            self.step(|job| {
                job.beat = Some(Beat {
                    id: placed.beat,
                    reused: placed.reused && !asked,
                })
            })?;
        }
        if let (Some(wav), false) = (wav, job.wav_done) {
            self.note(|job| job.message = "Adding the WAV".into())?;
            let added = block_on(cloud.attach_wav(mp3, wav))?;
            self.step(|job| {
                job.wav_done = true;
                if !added {
                    let kept = "This beat already had another WAV on 1CE, which was kept.";
                    job.note = Some(kept.into());
                }
            })?;
        }
        if kind == Kind::Pitch {
            self.pitch(&title)?;
        }
        Ok(())
    }

    /// Notes that 1CE is about to be asked for the beat. `true`: it was asked before.
    fn ask(&self) -> Result<bool, Fail> {
        let before = self.job()?.beat_asked;
        self.note(|job| job.beat_asked = true)?;
        Ok(before)
    }

    fn pack(
        &self,
        cloud: &Cloud,
        job: &Job,
        title: &str,
        mp3: u64,
        stems: Option<u64>,
    ) -> Result<(), Fail> {
        if job.pack.is_some() {
            return Ok(());
        }
        let to = &job.destination;
        let pack = match (&to.pack_id, &to.new_title) {
            (Some(pack), _) => pack.clone(),
            (None, Some(name)) => {
                let import = match &job.new_pack {
                    Some(import) => import.clone(),
                    None => uuid()?,
                };
                self.note(|job| job.new_pack = Some(import.clone()))?;
                block_on(cloud.new_pack(name, &import))?
            }
            _ => return Err(Fail::destination("Choose a pack.")),
        };
        let asked = self.ask()?;
        let placed = block_on(cloud.pack_beat(&pack, title, mp3, stems))?;
        self.step(|job| {
            // a beat that this job created before a change of destination is not a reused one
            let reused = match &job.beat {
                Some(beat) => beat.reused,
                None => placed.reused && !asked,
            };
            job.beat = Some(Beat {
                id: placed.beat,
                reused,
            });
            job.pack = Some(Pack {
                id: pack,
                title: job.destination.label().into(),
                created: job.destination.new_title.is_some(),
                tracks: placed.tracks,
            });
        })
        .map(|_| ())
    }

    /// The private link with the person's name and the draft. Nothing is sent to anyone.
    fn pitch(&self, title: &str) -> Result<(), Fail> {
        let job = self.job()?;
        let (None, Some(contact), Some(beat)) = (&job.pitch, &job.destination.contact, &job.beat)
        else {
            return Ok(());
        };
        let link = match &job.link {
            Some(link) => link.clone(),
            None => crate::desktop_upload::random_parameter()?,
        };
        self.note(|job| {
            job.link = Some(link.clone());
            job.message = "Creating the link and the draft".into();
        })?;
        let body = json!({
            "contato": contact, "kind": "beat", "item": beat.id, "titulo": title, "token": link,
        });
        let made = self.outside.studio(LINK, &body)?;
        let text = |field: &str| made.get(field).and_then(Value::as_str).map(str::to_owned);
        let (Some(send_id), Some(url)) = (text("id"), text("url")) else {
            return Err(Fail::later("Pitch did not answer as expected."));
        };
        self.step(|job| {
            job.pitch = Some(Pitch {
                contact: contact.clone(),
                send_id,
                url,
            })
        })
        .map(|_| ())
    }

    /// Uploads one file, or goes on with an upload that already started.
    fn upload(&self, cloud: &Cloud, job: &Job, part: &Part, title: &str) -> Result<u64, Fail> {
        let saved = part.sha256.as_ref().and_then(|sha| job.uploads.get(sha));
        match (saved, &part.sha256) {
            (Some(upload), _) if upload.ready => return Ok(upload.id),
            (Some(upload), Some(sha)) => {
                if let Some(file) = block_on(cloud.complete(upload.id, true))? {
                    return self.uploaded(sha, file, true);
                }
            }
            _ => {}
        }
        let kind = match part.kind {
            PartKind::Stems => "stems",
            _ => "audio",
        };
        if part.kind == PartKind::Stems && !part.path.exists() {
            let attempt = job.attempt.as_deref().unwrap_or(Path::new(""));
            export::pack_stems(self.outside, attempt, &part.path, &job.live.stop).map_err(
                |error| match error {
                    stems_zip::Failed::Cancelled => Fail::Cancelled,
                    stems_zip::Failed::Other(error) => Fail::stop(error),
                    stems_zip::Failed::TooLarge => Fail::stop("The stems are over 250 MB."),
                },
            )?;
        }
        let changed = "The exported files are not on this PC anymore, or they changed.";
        let mut asset = block_on(crate::desktop_upload::asset(
            &part.path.to_string_lossy(),
            kind,
        ))
        .map_err(|_| Fail::stop(changed))?;
        let sha = asset.metadata.sha256.clone();
        if part.sha256.as_ref().is_some_and(|saved| *saved != sha) {
            return Err(Fail::stop(changed));
        }
        asset.metadata.name = part.name(title);
        let live = self
            .note(|job| {
                job.message = "Uploading to 1CE".into();
                job.live.file = Some(part.kind);
                job.live.sent.store(0, Ordering::Relaxed);
                let saved = job.parts.iter_mut().find(|saved| saved.kind == part.kind);
                if let Some(saved) = saved {
                    saved.sha256 = Some(sha.clone());
                    saved.size = asset.metadata.size;
                }
            })?
            .live;
        let (file, url) = block_on(cloud.init(&asset))?;
        self.uploaded(&sha, file, url.is_none())?;
        let Some(url) = url else {
            return Ok(file);
        };
        block_on(cloud.put(url, asset, &live.sent, &live.stop))?;
        let file = block_on(cloud.complete(file, false))?
            .ok_or_else(|| Fail::later("1CE did not keep the file. The app tries again."))?;
        self.uploaded(&sha, file, true)
    }
    fn uploaded(&self, sha: &str, id: u64, ready: bool) -> Result<u64, Fail> {
        let edit = |job: &mut Job| {
            job.uploads.insert(sha.into(), Upload { id, ready });
        };
        if ready {
            self.step(edit)?;
        } else {
            self.note(edit)?;
        }
        Ok(id)
    }
}
