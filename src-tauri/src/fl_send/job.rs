//! The saved jobs, one small JSON file each in app data, and what the screen sees of them.
use super::{cloud::Upload, *};
pub(super) use crate::job_store::{now, uuid};
use crate::{
    connected_apps::uuid_shape,
    job_store::{Refused, Store, Stored},
    render::missing::Missing,
};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

const CHECK: &str = "Check the details before the upload";
const DECIDE: &str = "Upload it only if the beat is right as it is, or cancel this send, fix the project in FL Studio and send it again.";
const ROOTS: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum State {
    Queued,
    Exporting,
    Review,
    Uploading,
    Placing,
    Waiting,
    Failed,
    Done,
    Cancelled,
}
impl State {
    pub(super) fn ended(self) -> bool {
        matches!(self, State::Done | State::Cancelled | State::Failed)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Project {
    pub(super) folder: String,
    pub(super) expected_file: String,
    pub(super) title: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Library,
    Pack,
    Pitch,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Destination {
    #[serde(rename = "type")]
    pub(super) kind: Kind,
    pub(super) pack_id: Option<String>,
    pub(super) new_title: Option<String>,
    pub(super) contact: Option<String>,
    pub(super) label: Option<String>,
}
impl Destination {
    /// Only the fields that this kind of destination uses.
    pub(super) fn checked(self) -> Result<Self, String> {
        let mut clean = Destination {
            kind: self.kind,
            pack_id: None,
            new_title: None,
            contact: None,
            label: None,
        };
        match self.kind {
            Kind::Library => clean.label = Some("Library".into()),
            Kind::Pitch => {
                clean.contact = self
                    .contact
                    .filter(|id| id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit()));
                if clean.contact.is_none() {
                    return Err("Choose a person from Pitch.".into());
                }
            }
            Kind::Pack => match (self.pack_id, self.new_title) {
                (Some(id), None) if uuid_shape(&id) => {
                    clean.pack_id = Some(id.to_lowercase());
                    clean.label = self.label;
                }
                (None, Some(title)) => {
                    let title = title.trim().to_owned();
                    let long = title.encode_utf16().count() > 180;
                    if title.is_empty() || long || title.chars().any(char::is_control) {
                        return Err("Give the new pack a name with up to 180 characters.".into());
                    }
                    clean.label = Some(title.clone());
                    clean.new_title = Some(title);
                }
                _ => return Err("Choose a pack or name a new one.".into()),
            },
        }
        Ok(clean)
    }
    fn same(&self, other: &Self) -> bool {
        let place = |of: &Self| {
            let of = of.clone();
            (of.kind, of.pack_id, of.new_title, of.contact)
        };
        place(self) == place(other)
    }
    pub(super) fn label(&self) -> &str {
        self.label.as_deref().unwrap_or(match self.kind {
            Kind::Library => "Library",
            Kind::Pack => "Pack",
            Kind::Pitch => "Pitch",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Key {
    pub(super) root: String,
    pub(super) mode: Option<String>,
}
impl Key {
    /// The form has sharps only: a flat becomes the same note as a sharp.
    pub(super) fn sharp(root: &str, mode: &str) -> Self {
        let root = match root {
            "Db" => "C#",
            "Eb" => "D#",
            "Fb" => "E",
            "Gb" => "F#",
            "Ab" => "G#",
            "Bb" => "A#",
            "Cb" => "B",
            "E#" => "F",
            "B#" => "C",
            other => other,
        };
        Key {
            root: root.into(),
            mode: Some(mode.to_owned()).filter(|mode| !mode.is_empty()),
        }
    }
    fn checked(&self) -> Result<(&str, &str), String> {
        match (self.root.as_str(), self.mode.as_deref()) {
            (root, Some(mode @ ("minor" | "major"))) if ROOTS.contains(&root) => Ok((root, mode)),
            _ => Err("Choose the key: a note plus minor or major.".into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum KeyFrom {
    Title,
    Detected,
    None,
}

/// What Ygor checks before the upload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Details {
    pub(super) name: String,
    pub(super) bpm: Option<f64>,
    pub(super) key: Option<Key>,
    pub(super) key_from: KeyFrom,
    pub(super) producer: Option<String>,
}
impl Details {
    pub(super) fn title(&self, template: &str) -> Result<String, String> {
        let name = self.name.trim();
        if !(1..=120).contains(&name.chars().count()) || name.chars().any(char::is_control) {
            return Err("The name needs 1 to 120 characters.".into());
        }
        let bpm = self
            .bpm
            .filter(|bpm| (30. ..=300.).contains(bpm))
            .ok_or("The BPM goes from 30 to 300.")?;
        let key = self
            .key
            .as_ref()
            .ok_or("Choose the key: a note plus minor or major.")?
            .checked()?;
        let producer = self.producer.as_deref();
        let title = crate::naming::checked_title(template, name, bpm, key, producer)?;
        if title.encode_utf16().count() > 180 {
            return Err("The title is too long for 1CE. Use a shorter name.".into());
        }
        Ok(title)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum PartKind {
    Mp3,
    Wav,
    Stems,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Part {
    pub(super) kind: PartKind,
    pub(super) path: PathBuf,
    pub(super) size: u64,
    pub(super) sha256: Option<String>,
}
impl Part {
    /// The name of the file on 1CE: the checked title, without what a file name cannot have.
    pub(super) fn name(&self, title: &str) -> String {
        let safe = crate::naming::file_name(title);
        match self.kind {
            PartKind::Mp3 => format!("{safe}.mp3"),
            PartKind::Wav => format!("{safe}.wav"),
            PartKind::Stems => format!("{safe} stems.zip"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Beat {
    pub(super) id: String,
    pub(super) reused: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Pack {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) created: bool,
    pub(super) tracks: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Pitch {
    pub(super) contact: String,
    pub(super) send_id: String,
    pub(super) url: String,
}

/// What is happening right now. Not saved.
#[derive(Clone, Debug, Default)]
pub(super) struct Live {
    pub(super) stop: Arc<AtomicBool>,
    pub(super) sent: Arc<AtomicU64>,
    pub(super) file: Option<PartKind>,
    pub(super) percent: Option<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Job {
    pub(super) id: String,
    pub(super) created_at: u64,
    pub(super) updated_at: u64,
    pub(super) project: Project,
    pub(super) stems: bool,
    pub(super) template: String,
    pub(super) destination: Destination,
    pub(super) state: State,
    pub(super) message: String,
    pub(super) error: Option<String>,
    pub(super) retry_at: Option<u64>,
    /// The failure is about the destination: choosing another one can fix it.
    pub(super) change_destination: bool,
    /// Tries in a row without a finished step.
    pub(super) attempts: u32,
    pub(super) project_bpm: f64,
    /// The private folder of the export, with the validated audio.
    pub(super) attempt: Option<PathBuf>,
    /// The named files are in the music folders of this PC.
    pub(super) delivered: bool,
    pub(super) details: Option<Details>,
    pub(super) parts: Vec<Part>,
    /// Ygor clicked to upload.
    pub(super) confirmed: bool,
    pub(super) account: Option<String>,
    pub(super) uploads: BTreeMap<String, Upload>,
    /// The ID of the pack to create, saved before 1CE is asked for it.
    pub(super) new_pack: Option<String>,
    /// 1CE was asked to create the beat: a "reused" answer can be this same job.
    pub(super) beat_asked: bool,
    pub(super) beat: Option<Beat>,
    /// 1CE had the beat already, so the stems still have to go to it in a request of their own.
    #[serde(default)]
    pub(super) stems_left: bool,
    pub(super) wav_done: bool,
    pub(super) pack: Option<Pack>,
    /// The code of the private link, saved before 1CE is asked for it.
    pub(super) link: Option<String>,
    pub(super) pitch: Option<Pitch>,
    pub(super) note: Option<String>,
    /// What FL Studio could not load, so it is not in the audio.
    pub(super) missing: Option<Missing>,
    #[serde(skip)]
    pub(super) live: Live,
}

impl Job {
    pub(super) fn new(
        project: Project,
        stems: bool,
        template: String,
        destination: Destination,
        project_bpm: f64,
    ) -> Result<Self, String> {
        Ok(Job {
            id: uuid()?,
            created_at: now(),
            updated_at: now(),
            project,
            stems,
            template,
            destination,
            state: State::Queued,
            message: "Starting the export".into(),
            error: None,
            retry_at: None,
            change_destination: false,
            attempts: 0,
            project_bpm,
            attempt: None,
            delivered: false,
            details: None,
            parts: Vec::new(),
            confirmed: false,
            account: None,
            uploads: BTreeMap::new(),
            new_pack: None,
            beat_asked: false,
            beat: None,
            stems_left: false,
            wav_done: false,
            pack: None,
            link: None,
            pitch: None,
            note: None,
            missing: None,
            live: Live::default(),
        })
    }

    fn can_retry(&self) -> bool {
        match self.state {
            State::Waiting | State::Failed => true,
            State::Cancelled => self.attempt.is_some(),
            _ => false,
        }
    }
    fn can_cancel(&self) -> bool {
        match self.state {
            State::Queued | State::Review | State::Uploading | State::Waiting => true,
            State::Exporting => !self.live.stop.load(Ordering::Acquire),
            _ => false,
        }
    }
    fn can_move(&self) -> bool {
        self.state == State::Review || self.state == State::Failed && self.change_destination
    }

    /// Adds something that the user has to know about this send, once.
    pub(super) fn add_note(&mut self, more: &str) {
        match &mut self.note {
            Some(note) if note.contains(more) => {}
            Some(note) => *note = format!("{note} {more}"),
            None => self.note = Some(more.into()),
        }
    }

    pub(super) fn to_review(&mut self) {
        self.enter(State::Review, CHECK);
        let missing = self.missing.as_ref();
        let missing = missing.map(|missing| format!("{} {DECIDE}", missing.sentence()));
        for more in missing.iter().chain(&self.note) {
            let end = if self.message == CHECK { "." } else { "" };
            self.message += &format!("{end} {more}");
        }
        self.confirmed = false;
    }
    pub(super) fn enter(&mut self, state: State, message: impl Into<String>) {
        self.state = state;
        self.message = message.into();
        self.error = None;
        self.retry_at = None;
        self.change_destination = false;
        self.live.percent = None;
        self.live.file = None;
    }
    pub(super) fn fail(&mut self, error: String, destination: bool) {
        self.enter(State::Failed, "This send stopped");
        self.error = Some(error);
        self.change_destination = destination;
    }

    fn move_to(&mut self, destination: Option<Destination>) -> Result<(), String> {
        let Some(destination) = destination else {
            return Ok(());
        };
        if !self.destination.same(&destination) {
            if !self.can_move() {
                return Err("The destination cannot change anymore.".into());
            }
            // the beat stays: 1CE has one beat per audio, and it can go to any destination
            self.new_pack = None;
            self.pack = None;
            self.link = None;
            self.pitch = None;
        }
        self.destination = destination;
        Ok(())
    }

    /// Ygor's click that starts the upload.
    pub(super) fn confirm(
        &mut self,
        name: String,
        bpm: f64,
        key: Key,
        destination: Option<Destination>,
    ) -> Result<(), String> {
        if self.state != State::Review {
            return Err("This send is not waiting for the check anymore.".into());
        }
        let details = self.with_details(name, bpm, key)?;
        details.title(&self.template)?;
        self.move_to(destination)?;
        self.details = Some(details);
        self.confirmed = true;
        self.attempts = 0;
        self.live = Live::default();
        self.enter(State::Uploading, "Starting the upload");
        Ok(())
    }
    pub(super) fn with_details(&self, name: String, bpm: f64, key: Key) -> Result<Details, String> {
        let now = self
            .details
            .as_ref()
            .ok_or("This send is not ready for the check yet.")?;
        Ok(Details {
            name: name.trim().to_owned(),
            bpm: Some(bpm),
            key: Some(key),
            ..now.clone()
        })
    }

    pub(super) fn retry(&mut self, destination: Option<Destination>) -> Result<(), String> {
        if !self.can_retry() {
            return Err("There is nothing to try again here.".into());
        }
        self.move_to(destination)?;
        self.attempts = 0;
        self.live = Live::default();
        let cancelled = self.state == State::Cancelled;
        // a cancelled upload goes back to the check, unless the beat is on 1CE already
        if self.confirmed && (!cancelled || self.beat.is_some()) {
            self.enter(State::Uploading, "Starting the upload");
        } else if self.details.is_some() {
            self.to_review();
        } else {
            if self
                .error
                .as_deref()
                .is_some_and(|e| e.contains("export it again"))
            {
                self.attempt = None;
            }
            self.enter(State::Queued, "Starting the export");
        }
        Ok(())
    }

    /// Stops the job. Files on this PC and beats on 1CE stay where they are.
    pub(super) fn cancel(&mut self) -> Result<(), String> {
        if !self.can_cancel() {
            return Err("This send cannot be cancelled now.".into());
        }
        self.live.stop.store(true, Ordering::Release);
        if self.state == State::Exporting {
            self.message = "Stopping the export".into();
        } else {
            self.cancelled();
        }
        Ok(())
    }
    pub(super) fn cancelled(&mut self) {
        let message = match (&self.beat, &self.attempt) {
            (Some(_), _) => "Stopped. The beat is already in your 1CE Library.",
            (None, Some(_)) => "Files are still on this PC",
            (None, None) => "Stopped. The project was not changed.",
        };
        self.enter(State::Cancelled, message);
    }

    /// How much of the way to 1CE is done, to tell progress from a loop.
    pub(super) fn steps_done(&self) -> usize {
        self.uploads.values().filter(|upload| upload.ready).count()
            + [
                self.beat.is_some(),
                self.wav_done,
                self.pack.is_some(),
                self.pitch.is_some(),
            ]
            .into_iter()
            .filter(|done| *done)
            .count()
    }
    fn uploaded(&self, part: &Part) -> bool {
        let upload = part.sha256.as_ref().and_then(|sha| self.uploads.get(sha));
        upload.is_some_and(|upload| upload.ready)
    }

    pub(super) fn view(&self) -> Value {
        let progress = match self.state {
            State::Exporting => json!(self.live.percent),
            State::Uploading => {
                let sent = self.live.sent.load(Ordering::Relaxed);
                let sent = self.parts.iter().map(|part| {
                    if self.uploaded(part) {
                        part.size
                    } else if self.live.file == Some(part.kind) {
                        sent.min(part.size)
                    } else {
                        0
                    }
                });
                json!({
                    "file": self.live.file.unwrap_or(PartKind::Mp3),
                    "sent": sent.sum::<u64>(),
                    "total": self.parts.iter().map(|part| part.size).sum::<u64>(),
                })
            }
            _ => Value::Null,
        };
        let review = self.details.as_ref().map(|details| {
            let title = details.title(&self.template).ok();
            let file = title.as_deref().unwrap_or(&self.project.title);
            let files: Vec<_> = self
                .parts
                .iter()
                .map(|part| json!({"kind": part.kind, "name": part.name(file), "size": part.size}))
                .collect();
            json!({
                "name": details.name, "bpm": details.bpm, "key": details.key,
                "keyFrom": details.key_from, "producer": details.producer,
                "title": title, "files": files,
            })
        });
        let result = self.beat.as_ref().map(|beat| {
            json!({"beatId": beat.id, "beatReused": beat.reused, "pack": self.pack, "pitch": self.pitch})
        });
        json!({
            "id": self.id, "createdAt": self.created_at, "updatedAt": self.updated_at,
            "project": {"folder": self.project.folder, "title": self.project.title},
            "stems": self.stems,
            "destination": {
                "type": self.destination.kind, "packId": self.destination.pack_id,
                "newTitle": self.destination.new_title, "contact": self.destination.contact,
                "label": self.destination.label(),
            },
            "state": self.state, "message": self.message, "error": self.error,
            "retryAt": self.retry_at,
            "can": {
                "confirm": self.state == State::Review, "retry": self.can_retry(),
                "cancel": self.can_cancel(), "remove": self.state.ended(),
                "changeDestination": self.can_move(),
            },
            "progress": progress, "review": review, "result": result,
            "missing": self.missing,
        })
    }
}

pub(super) type Shared = Store<Job>;

impl Stored for Job {
    const WHAT: &'static str = "send";
    const KEEP: usize = 100;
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
        self.state.ended()
    }
    fn forgettable(&self) -> bool {
        matches!(self.state, State::Done | State::Cancelled)
    }
    fn clash(&self, other: &Self) -> Option<Refused> {
        jobs::same_folder(&other.project.folder, &self.project.folder).then(|| {
            let twice = "This project is already on its way. Finish or cancel that send first.";
            Refused::new("already_running", twice)
        })
    }
    /// An export that was cut by closing the app waits for "Try again".
    fn restarted(&mut self) {
        if self.state == State::Exporting {
            let closed = "1CE Desktop was closed during the export. Try again.";
            self.fail(closed.into(), false);
        }
    }
}
