//! Jobs that survive the app: one small JSON file each, and what the workers and the screen need
//! to change them safely. Used by the FL Studio sends, the WAV jobs and the WhatsApp sends.
use serde::{de::DeserializeOwned, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// A refused command: a code for the screen, a sentence for the person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Refused {
    pub(crate) code: &'static str,
    pub(crate) error: String,
    /// The beats that the refusal is about.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) beats: Vec<String>,
}
impl Refused {
    pub(crate) fn new(code: &'static str, error: impl Into<String>) -> Self {
        Refused {
            code,
            error: error.into(),
            beats: Vec::new(),
        }
    }
}
impl From<String> for Refused {
    fn from(error: String) -> Self {
        Refused::new("failed", error)
    }
}
impl From<Refused> for String {
    fn from(refused: Refused) -> Self {
        refused.error
    }
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

/// A random UUID (version 4).
pub(crate) fn uuid() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "Could not start. Try again.")?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let parts = [
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ];
    Ok(parts.join("-"))
}

/// Replaces a JSON file in one step: after a crash there is the old one or the new one.
pub(crate) fn write_json(target: &Path, value: &impl Serialize) -> std::io::Result<()> {
    let folder = target.parent().unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    temp.write_all(&serde_json::to_vec_pretty(value)?)?;
    temp.as_file().sync_all()?;
    temp.persist(target)?;
    Ok(())
}

pub(crate) trait Stored: Clone + Serialize + DeserializeOwned {
    /// The word for one of these in a sentence.
    const WHAT: &'static str;
    const KEEP: usize;
    fn id(&self) -> &str;
    fn created_at(&self) -> u64;
    fn touch(&mut self);
    /// Nothing runs and nothing waits: it can leave the list.
    fn ended(&self) -> bool;
    /// Leaves by itself when the list is full.
    fn forgettable(&self) -> bool;
    /// Why `self` cannot start next to `other`, which has not ended.
    fn clash(&self, other: &Self) -> Option<Refused>;
    /// The app was closed while this one was on the list.
    fn restarted(&mut self);
}

struct Saved<J> {
    folder: Option<PathBuf>,
    /// Oldest first.
    jobs: Vec<J>,
}
pub(crate) struct Store<J> {
    saved: Mutex<Saved<J>>,
    wake: Condvar,
}
impl<J> Default for Store<J> {
    fn default() -> Self {
        Store {
            saved: Mutex::new(Saved {
                folder: None,
                jobs: Vec::new(),
            }),
            wake: Condvar::new(),
        }
    }
}

fn not_saved<J: Stored>() -> Refused {
    let what = J::WHAT;
    Refused::new(
        "disk",
        format!("Could not save this {what} on this PC. Check the free space."),
    )
}
fn gone<J: Stored>() -> Refused {
    let what = J::WHAT;
    Refused::new(
        "not_now",
        format!("This {what} is not on the list anymore."),
    )
}
fn file(folder: &Path, id: &str) -> PathBuf {
    folder.join(format!("{id}.json"))
}
fn write<J: Stored>(folder: &Path, job: &J) -> Result<(), Refused> {
    write_json(&file(folder, job.id()), job).map_err(|_| not_saved::<J>())
}

impl<J: Stored> Store<J> {
    /// Reads the saved jobs.
    pub(crate) fn load(&self, folder: PathBuf) -> std::io::Result<()> {
        std::fs::create_dir_all(&folder)?;
        let mut jobs: Vec<J> = std::fs::read_dir(&folder)?
            .filter_map(|file| std::fs::read(file.ok()?.path()).ok())
            .filter_map(|bytes| serde_json::from_slice(&bytes).ok())
            .collect();
        jobs.sort_by(|a, b| (a.created_at(), a.id()).cmp(&(b.created_at(), b.id())));
        jobs.iter_mut().for_each(J::restarted);
        let mut saved = self.lock();
        saved.jobs = jobs;
        saved.folder = Some(folder);
        Ok(())
    }
    fn lock(&self) -> MutexGuard<'_, Saved<J>> {
        self.saved.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Newest first.
    pub(crate) fn list(&self) -> Vec<J> {
        self.lock().jobs.iter().rev().cloned().collect()
    }
    pub(crate) fn get(&self, id: &str) -> Result<J, Refused> {
        let saved = self.lock();
        let job = saved.jobs.iter().find(|job| job.id() == id);
        job.cloned().ok_or_else(gone::<J>)
    }
    /// A file that a job needs until it ends, such as the stems ZIP.
    pub(crate) fn work(&self, id: &str, kind: &str) -> Result<PathBuf, Refused> {
        let folder = self.lock().folder.clone().ok_or_else(not_saved::<J>)?;
        let folder = folder.join("work");
        std::fs::create_dir_all(&folder).map_err(|_| not_saved::<J>())?;
        Ok(folder.join(format!("{id}.{kind}")))
    }
    pub(crate) fn forget_work(&self, id: &str) {
        let Some(folder) = self.lock().folder.clone() else {
            return;
        };
        let made = std::fs::read_dir(folder.join("work"));
        for file in made.into_iter().flatten().flatten() {
            let name = file.file_name();
            if Path::new(&name).file_stem().is_some_and(|stem| stem == id) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }

    pub(crate) fn add(&self, job: J) -> Result<J, Refused> {
        let mut saved = self.lock();
        let folder = saved.folder.clone().ok_or_else(not_saved::<J>)?;
        let mut running = saved.jobs.iter().filter(|other| !other.ended());
        if let Some(refused) = running.find_map(|other| job.clash(other)) {
            return Err(refused);
        }
        write(&folder, &job)?;
        saved.jobs.push(job.clone());
        while saved.jobs.len() > J::KEEP {
            let Some(old) = saved.jobs.iter().position(J::forgettable) else {
                break;
            };
            let old = saved.jobs.remove(old);
            let _ = std::fs::remove_file(file(&folder, old.id()));
        }
        drop(saved);
        self.wake.notify_all();
        Ok(job)
    }

    /// Changes a job and saves it. When `edit` refuses or the disk is full, nothing changes.
    pub(crate) fn change<E: From<Refused>>(
        &self,
        id: &str,
        edit: impl FnOnce(&mut J) -> Result<(), E>,
    ) -> Result<J, E> {
        let mut saved = self.lock();
        let folder = saved.folder.clone().ok_or_else(not_saved::<J>)?;
        let job = saved.jobs.iter_mut().find(|job| job.id() == id);
        let job = job.ok_or_else(gone::<J>)?;
        let mut next = job.clone();
        edit(&mut next)?;
        next.touch();
        write(&folder, &next)?;
        *job = next.clone();
        drop(saved);
        self.wake.notify_all();
        Ok(next)
    }
    /// The end of a worker's turn: shown even when it cannot be saved.
    pub(crate) fn settle(&self, id: &str, edit: impl FnOnce(&mut J)) {
        let mut saved = self.lock();
        let folder = saved.folder.clone();
        if let Some(job) = saved.jobs.iter_mut().find(|job| job.id() == id) {
            edit(job);
            job.touch();
            if let Some(folder) = folder {
                let _ = write(&folder, job);
            }
        }
        drop(saved);
        self.wake.notify_all();
    }
    /// Text and progress for the screen, not worth a write to disk.
    pub(crate) fn show(&self, id: &str, edit: impl FnOnce(&mut J)) {
        if let Some(job) = self.lock().jobs.iter_mut().find(|job| job.id() == id) {
            edit(job);
        }
    }

    pub(crate) fn remove(&self, id: &str) -> Result<(), Refused> {
        let what = J::WHAT;
        let mut saved = self.lock();
        let folder = saved.folder.clone().ok_or_else(not_saved::<J>)?;
        let Some(index) = saved.jobs.iter().position(|job| job.id() == id) else {
            return Ok(());
        };
        if !saved.jobs[index].ended() {
            let first = format!("Cancel this {what} before you remove it.");
            return Err(Refused::new("not_now", first));
        }
        match std::fs::remove_file(file(&folder, id)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                let failed = format!("Could not remove this {what}. Try again.");
                return Err(Refused::new("disk", failed));
            }
            _ => {}
        }
        saved.jobs.remove(index);
        drop(saved);
        self.forget_work(id);
        Ok(())
    }

    /// Waits for the oldest job that `pick` wants.
    pub(crate) fn wait_for(&self, pick: impl Fn(&J) -> bool) -> String {
        let mut saved = self.lock();
        loop {
            if let Some(job) = saved.jobs.iter().find(|job| pick(job)) {
                return job.id().to_owned();
            }
            saved = match self.wake.wait_timeout(saved, Duration::from_secs(2)) {
                Ok((saved, _)) => saved,
                Err(error) => error.into_inner().0,
            };
        }
    }
}
