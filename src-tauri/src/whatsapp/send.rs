//! The saved WhatsApp sends, and what the screen sees of them.
use super::contacts::Contact;
use crate::{
    fl_send::cloud::Fail,
    job_store::{now, uuid, Refused, Stored},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum State {
    Preparing,
    Connecting,
    Ready,
    Attached,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct File {
    pub(super) beat_id: String,
    pub(super) title: String,
    pub(super) name: String,
    pub(super) size: u64,
    /// It is in the folder of the send.
    pub(super) ready: bool,
    /// The WAV on 1CE. `None`: only this PC has it.
    pub(super) online: Option<u64>,
}

/// What is happening right now. Not saved.
#[derive(Clone, Debug, Default)]
pub(super) struct Live {
    pub(super) stop: Arc<AtomicBool>,
    pub(super) got: Arc<AtomicU64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Send {
    pub(super) id: String,
    created_at: u64,
    updated_at: u64,
    /// `None`: the person chooses the chat in WhatsApp.
    pub(super) contact: Option<Contact>,
    pub(super) files: Vec<File>,
    pub(super) state: State,
    pub(super) message: String,
    pub(super) error: Option<String>,
    pub(super) code: Option<String>,
    /// The chat was on screen, so the person may have sent the files.
    opened: bool,
    #[serde(skip)]
    pub(super) live: Live,
}

const PREPARING: &str = "Getting the WAV files ready";
pub(super) const OPENING: &str = "Opening WhatsApp";

impl Send {
    pub(super) fn new(contact: Option<Contact>, files: Vec<File>) -> Result<Self, Refused> {
        Ok(Send {
            id: uuid()?,
            created_at: now(),
            updated_at: now(),
            contact,
            files,
            state: State::Preparing,
            message: PREPARING.into(),
            error: None,
            code: None,
            opened: false,
            live: Live::default(),
        })
    }
    pub(super) fn phone(&self) -> Option<&str> {
        self.contact.as_ref().map(|contact| contact.phone.as_str())
    }
    fn size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
    fn gathered(&self) -> bool {
        self.files.iter().all(|file| file.ready)
    }

    pub(super) fn enter(&mut self, state: State, message: impl Into<String>) {
        self.state = state;
        self.message = message.into();
        self.error = None;
        self.code = None;
    }
    pub(super) fn stopped(&mut self, fail: Fail) {
        let Refused { code, error, .. } = match fail {
            Fail::Cancelled => return self.enter(State::Cancelled, "Stopped. Nothing was sent."),
            fail => fail.into(),
        };
        self.fail(code, error);
    }
    fn fail(&mut self, code: &str, error: String) {
        self.enter(State::Failed, "This send stopped");
        self.error = Some(error);
        self.code = Some(code.into());
    }
    /// The chat is on screen and "Document" gets the files.
    pub(super) fn ready(&mut self) {
        self.opened = true;
        self.enter(
            State::Ready,
            if self.contact.is_some() {
                "In WhatsApp, click + and then Document. The WAV files go in by themselves."
            } else {
                "In WhatsApp, open the chat, click + and then Document. The WAV files go in by \
                 themselves."
            },
        );
    }
    pub(super) fn attached(&mut self) {
        self.enter(
            State::Attached,
            "The WAV files are in WhatsApp, not sent yet. Press Send there.",
        );
    }

    fn waits(&self) -> bool {
        matches!(
            self.state,
            State::Connecting | State::Ready | State::Attached
        )
    }
    pub(super) fn can_open(&self) -> bool {
        self.waits()
    }
    /// The files are on this PC until the send ends well or is cancelled.
    pub(super) fn can_files(&self) -> bool {
        self.gathered() && (self.waits() || self.state == State::Failed)
    }
    pub(super) fn can_done(&self) -> bool {
        self.opened && (self.waits() || self.state == State::Failed)
    }
    pub(super) fn can_retry(&self) -> bool {
        self.state == State::Failed
    }
    pub(super) fn done(&mut self) -> Result<(), Refused> {
        if !self.can_done() {
            let early = "This send cannot be marked as sent now.";
            return Err(Refused::new("not_now", early));
        }
        self.enter(State::Done, "Marked as sent by you");
        Ok(())
    }
    pub(super) fn retry(&mut self, files: Vec<File>) -> Result<(), Refused> {
        if !self.can_retry() {
            let nothing = "There is nothing to try again here.";
            return Err(Refused::new("not_now", nothing));
        }
        self.files = files;
        self.live = Live::default();
        self.enter(State::Preparing, PREPARING);
        Ok(())
    }
    pub(super) fn cancel(&mut self) -> Result<(), Refused> {
        if self.ended() {
            let late = "This send cannot be cancelled now.";
            return Err(Refused::new("not_now", late));
        }
        self.live.stop.store(true, Ordering::Release);
        self.enter(
            State::Cancelled,
            if self.opened {
                "Stopped. Nothing more goes from the app to WhatsApp."
            } else {
                "Stopped. Nothing was sent."
            },
        );
        Ok(())
    }

    pub(super) fn view(&self) -> Value {
        let files: Vec<_> = self
            .files
            .iter()
            .map(|file| {
                json!({
                    "beatId": file.beat_id, "title": file.title, "name": file.name,
                    "size": file.size, "ready": file.ready,
                })
            })
            .collect();
        let progress = (self.state == State::Preparing).then(|| {
            let ready = self.files.iter().filter(|file| file.ready);
            let ready: u64 = ready.map(|file| file.size).sum();
            let got = ready + self.live.got.load(Ordering::Relaxed);
            json!({"sent": got.min(self.size()), "total": self.size()})
        });
        json!({
            "id": self.id, "createdAt": self.created_at, "updatedAt": self.updated_at,
            "contact": self.contact, "files": files, "size": self.size(),
            "state": self.state, "message": self.message, "error": self.error, "code": self.code,
            "can": {
                "open": self.can_open(), "files": self.can_files(), "done": self.can_done(),
                "retry": self.can_retry(), "cancel": !self.ended(), "remove": self.ended(),
            },
            "progress": progress,
        })
    }
}

impl Stored for Send {
    const WHAT: &'static str = "send";
    const KEEP: usize = 50;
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
        matches!(self.state, State::Done | State::Failed | State::Cancelled)
    }
    fn forgettable(&self) -> bool {
        self.ended()
    }
    /// One at a time: there is one window and one "Document" button.
    fn clash(&self, _: &Self) -> Option<Refused> {
        let one = "Another WhatsApp send is open. Finish or cancel it first.";
        Some(Refused::new("send_busy", one))
    }
    fn restarted(&mut self) {
        if !self.ended() {
            let closed = "1CE Desktop was closed before this send ended. Try again.";
            self.fail("interrupted", closed.into());
        }
    }
}
