//! The saved WAV jobs, and what the screen sees of them.
use super::*;
use crate::{
    desktop_upload::SIGN_IN_AGAIN,
    fl_send::cloud::{pause, Upload},
    job_store::{now, uuid, Refused, Stored},
    render::missing::Missing,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum State {
    Queued,
    Exporting,
    Checking,
    Review,
    Uploading,
    Waiting,
    Failed,
    Done,
    Cancelled,
}

/// What the beat does not have on 1CE.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Want {
    Wav,
    Stems,
}
impl Want {
    /// The working file of this part.
    pub(super) fn file(self) -> &'static str {
        match self {
            Want::Wav => "wav",
            Want::Stems => "zip",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Beat {
    pub(super) id: String,
    pub(super) title: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Project {
    pub(super) folder: String,
    pub(super) expected_file: String,
    pub(super) title: String,
}

/// A file of the render that waits for its upload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Part {
    pub(super) kind: Want,
    pub(super) size: u64,
    pub(super) sha256: Option<String>,
}

/// The audio of the beat on 1CE that the WAV was compared with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Audio {
    pub(super) id: u64,
    pub(super) sha256: String,
}

/// What is happening right now. Not saved.
#[derive(Clone, Debug, Default)]
pub(super) struct Live {
    pub(super) stop: Arc<AtomicBool>,
    pub(super) sent: Arc<AtomicU64>,
    pub(super) file: Option<Want>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Job {
    pub(super) id: String,
    pub(super) created_at: u64,
    pub(super) updated_at: u64,
    pub(super) beat: Beat,
    pub(super) project: Project,
    pub(super) wants: Vec<Want>,
    pub(super) state: State,
    pub(super) message: String,
    pub(super) error: Option<String>,
    pub(super) code: Option<String>,
    pub(super) retry_at: Option<u64>,
    /// Tries in a row without a finished step.
    pub(super) attempts: u32,
    /// The WAV first. Empty until the render is done.
    pub(super) parts: Vec<Part>,
    /// FL Studio could not find a plugin or a sample of the project.
    pub(super) incomplete: bool,
    /// Which ones.
    pub(super) missing: Option<Missing>,
    pub(super) audio: Option<Audio>,
    pub(super) check: Option<Check>,
    /// The WAV is this beat: the comparison or the person said so.
    pub(super) passed: bool,
    pub(super) account: Option<String>,
    pub(super) uploads: BTreeMap<String, Upload>,
    /// The parts that need nothing more, and whether this job put them on the beat.
    pub(super) settled: BTreeMap<String, bool>,
    /// The WAV with the title of the beat on this PC.
    pub(super) file: Option<PathBuf>,
    pub(super) notes: Vec<String>,
    #[serde(skip)]
    pub(super) live: Live,
}

const QUEUED: &str = "Waiting for its turn";

impl Job {
    pub(super) fn new(beat: Beat, project: Project, wants: Vec<Want>) -> Result<Self, Refused> {
        Ok(Job {
            id: uuid()?,
            created_at: now(),
            updated_at: now(),
            beat,
            project,
            wants,
            state: State::Queued,
            message: QUEUED.into(),
            error: None,
            code: None,
            retry_at: None,
            attempts: 0,
            parts: Vec::new(),
            incomplete: false,
            missing: None,
            audio: None,
            check: None,
            passed: false,
            account: None,
            uploads: BTreeMap::new(),
            settled: BTreeMap::new(),
            file: None,
            notes: Vec::new(),
            live: Live::default(),
        })
    }

    pub(super) fn part(&self, kind: Want) -> Option<&Part> {
        self.parts.iter().find(|part| part.kind == kind)
    }
    pub(super) fn stopping(&self) -> bool {
        self.live.stop.load(Ordering::Acquire)
    }
    /// Which half goes on with this job now. `passed`: the upload, otherwise the render.
    pub(super) fn due(&self, passed: bool) -> bool {
        match self.state {
            State::Queued => !passed,
            State::Uploading => passed,
            State::Waiting => self.passed == passed && self.retry_at.is_none_or(|at| at <= now()),
            _ => false,
        }
    }

    pub(super) fn enter(&mut self, state: State, message: impl Into<String>) {
        self.state = state;
        self.message = message.into();
        self.error = None;
        self.code = None;
        self.retry_at = None;
        self.live.file = None;
    }
    /// The end of a turn that did not finish.
    pub(super) fn stopped(&mut self, fail: Fail) {
        match fail {
            Fail::Cancelled => self.cancelled(),
            Fail::Later { message, after } => {
                self.attempts += 1;
                let at = now() + pause(self.attempts, after);
                self.enter(State::Waiting, message);
                self.retry_at = Some(at);
            }
            Fail::Stop { message, code, .. } => self.fail(code, message),
            Fail::Expired | Fail::Resend => self.fail("signed_out", SIGN_IN_AGAIN.into()),
        }
    }
    fn fail(&mut self, code: &str, error: String) {
        self.enter(State::Failed, "This job stopped");
        self.error = Some(error);
        self.code = Some(code.into());
    }
    pub(super) fn review(&mut self) {
        let (code, why) = match self.check {
            _ if self.incomplete => (
                "project_incomplete",
                self.missing.clone().unwrap_or_default().sentence(),
            ),
            Some(_) => (
                "different_audio",
                "It does not sound like the beat on 1CE.".into(),
            ),
            None => (
                "different_audio",
                "The app could not compare it with the beat on 1CE.".into(),
            ),
        };
        let why = format!("{why} Nothing was uploaded.");
        self.enter(State::Review, why);
        self.code = Some(code.into());
    }
    pub(super) fn cancelled(&mut self) {
        let added = self.settled.values().any(|added| *added);
        self.enter(
            State::Cancelled,
            if added {
                "Stopped. What was already added stays on the beat."
            } else {
                "Stopped. The project and the beat were not changed."
            },
        );
    }
    pub(super) fn done(&mut self) {
        let mut message = match (self.added(Want::Wav), self.added(Want::Stems)) {
            (true, true) => "WAV and stems added to the beat.",
            (true, false) => "WAV added to the beat.",
            (false, true) => "Stems added to the beat.",
            (false, false) => "Nothing was added.",
        }
        .to_owned();
        for note in &self.notes {
            message = format!("{message} {note}");
        }
        self.enter(State::Done, message);
    }
    fn note(&mut self, note: &str) {
        if !self.notes.iter().any(|saved| saved == note) {
            self.notes.push(note.into());
        }
    }

    pub(super) fn settle(&mut self, kind: Want, added: bool) {
        self.settled.insert(kind.file().into(), added);
    }
    /// This part does not go to the beat, for a reason that the person reads at the end.
    pub(super) fn leave(&mut self, kind: Want, why: &str) {
        if self.open(kind) {
            self.settle(kind, false);
            self.note(why);
        }
    }
    pub(super) fn finished(&self) -> bool {
        !self.wants.iter().any(|kind| self.open(*kind))
    }
    pub(super) fn open(&self, kind: Want) -> bool {
        self.wants.contains(&kind) && !self.settled.contains_key(kind.file())
    }
    fn added(&self, kind: Want) -> bool {
        self.settled.get(kind.file()) == Some(&true)
    }
    /// How much of the way to 1CE is done, to tell progress from a loop.
    pub(super) fn steps_done(&self) -> usize {
        self.settled.len() + self.uploads.values().filter(|upload| upload.ready).count()
    }

    fn can_retry(&self) -> bool {
        matches!(self.state, State::Waiting | State::Failed)
    }
    fn can_cancel(&self) -> bool {
        match self.state {
            State::Queued | State::Review | State::Uploading | State::Waiting => true,
            State::Exporting | State::Checking => !self.stopping(),
            _ => false,
        }
    }
    /// Another project can fix it.
    fn can_project(&self) -> bool {
        let code = self.code.as_deref().unwrap_or_default();
        self.state == State::Review
            || self.state == State::Failed
                && matches!(code, "project_missing" | "export_failed" | "no_wav")
    }

    pub(super) fn retry(&mut self, project: Option<Project>) -> Result<(), Refused> {
        let allowed = match project {
            Some(_) => self.can_project(),
            None => self.can_retry(),
        };
        if !allowed {
            let nothing = "There is nothing to try again here.";
            return Err(Refused::new("not_now", nothing));
        }
        let render = ["project_missing", "export_failed", "no_wav", "file_gone"];
        let code = self.code.as_deref().unwrap_or_default();
        let again = project.is_some() || render.contains(&code);
        if again || code == "audio_changed" {
            self.passed = false;
            self.check = None;
        }
        if again {
            self.parts.clear();
            self.notes.clear();
            self.settled.retain(|_, added| *added);
        }
        if let Some(project) = project {
            self.project = project;
        }
        self.attempts = 0;
        self.live = Live::default();
        if self.passed {
            self.pass();
        } else {
            self.enter(State::Queued, QUEUED);
        }
        Ok(())
    }
    /// Between the check and the end: its files wait for the upload.
    pub(super) fn sending(&self) -> bool {
        self.passed && matches!(self.state, State::Uploading | State::Waiting)
    }
    pub(super) fn pass(&mut self) {
        self.passed = true;
        self.attempts = 0;
        self.enter(State::Uploading, "Starting the upload");
    }
    /// The person says that this WAV is the beat.
    pub(super) fn accept(&mut self) -> Result<(), Refused> {
        if self.state != State::Review {
            let late = "This job is not waiting for a choice anymore.";
            return Err(Refused::new("not_now", late));
        }
        self.pass();
        Ok(())
    }
    /// Stops the job. Nothing leaves the beat or this PC.
    pub(super) fn cancel(&mut self) -> Result<(), Refused> {
        if !self.can_cancel() {
            let late = "This job cannot be cancelled now.";
            return Err(Refused::new("not_now", late));
        }
        self.live.stop.store(true, Ordering::Release);
        if matches!(self.state, State::Exporting | State::Checking) {
            self.message = "Stopping".into();
        } else {
            self.cancelled();
        }
        Ok(())
    }

    pub(super) fn view(&self) -> Value {
        let sending = self.live.file.filter(|_| self.state == State::Uploading);
        let progress = sending.and_then(|file| {
            let total = self.part(file)?.size;
            let sent = self.live.sent.load(Ordering::Relaxed).min(total);
            Some(json!({"file": file, "sent": sent, "total": total}))
        });
        let result = (self.state == State::Done).then(|| {
            let size = self.part(Want::Wav).map(|wav| wav.size);
            json!({
                "wav": self.added(Want::Wav), "stems": self.added(Want::Stems),
                "file": self.file, "size": size.filter(|_| self.file.is_some()),
            })
        });
        json!({
            "id": self.id, "createdAt": self.created_at, "updatedAt": self.updated_at,
            "beat": self.beat, "project": self.project, "wants": self.wants,
            "state": self.state, "message": self.message, "error": self.error,
            "code": self.code, "retryAt": self.retry_at,
            "can": {
                "retry": self.can_retry(), "use": self.state == State::Review,
                "cancel": self.can_cancel(), "remove": self.ended(),
                "project": self.can_project(),
            },
            "progress": progress, "check": self.check, "result": result,
            "missing": self.missing,
        })
    }
}

impl Stored for Job {
    const WHAT: &'static str = "job";
    const KEEP: usize = 200;
    fn id(&self) -> &str {
        &self.id
    }
    fn created_at(&self) -> u64 {
        self.created_at
    }
    fn touch(&mut self) {
        self.updated_at = now();
    }
    fn ended(&self) -> bool {
        matches!(self.state, State::Done | State::Cancelled | State::Failed)
    }
    fn forgettable(&self) -> bool {
        matches!(self.state, State::Done | State::Cancelled)
    }
    fn clash(&self, other: &Self) -> Option<Refused> {
        (self.beat.id == other.beat.id).then(|| {
            let twice = "This beat already has a job. Finish or cancel it first.";
            Refused::new("already_running", twice)
        })
    }
    /// A render that was cut by closing the app waits for "Try again". The rest goes on.
    fn restarted(&mut self) {
        match self.state {
            State::Exporting => self.fail(
                "interrupted",
                "1CE Desktop was closed during the export. Try again.".into(),
            ),
            State::Checking => self.enter(State::Queued, QUEUED),
            _ => {}
        }
    }
}
