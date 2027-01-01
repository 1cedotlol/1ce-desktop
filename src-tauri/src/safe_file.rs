//! The user's settings on disk. Same rules as the Studio (studio/guarda.py, docs/data-safety.md):
//! - a write is all or nothing: a power cut leaves the old file or the new one, never half of it;
//! - each file has an equal copy beside it (`.bak`); a file that does not open comes back from it;
//! - a damaged file is renamed (`.damaged-<date>`), not deleted, and the user gets a notice;
//! - a file that another program holds is not an empty file: the copy is used, or it is an error.
use crate::notices::{self, State};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

/// How long to try again while another program (antivirus, backup) holds the file.
pub(crate) const WAIT: Duration = Duration::from_secs(2);
const KEEP_DAMAGED: usize = 3;
/// One read or write at a time: Windows refuses to replace a file that another thread is reading.
static IO: Mutex<()> = Mutex::new(());

fn insist<T>(wait: Duration, mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let end = Instant::now() + wait;
    loop {
        match action() {
            Err(error) if error.kind() != io::ErrorKind::NotFound && Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(20));
            }
            done => return done,
        }
    }
}

fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ending);
    name.into()
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match insist(WAIT, || fs::read(path)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Replaces one file in one step, with the bytes already on the disk before the switch.
pub(crate) fn replace(path: &Path, bytes: &[u8], wait: Duration) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let temp = beside(path, ".tmp");
    let done = insist(wait, || {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()
    })
    .and_then(|()| insist(wait, || fs::rename(&temp, path)));
    if done.is_err() {
        let _ = fs::remove_file(&temp);
    }
    done
}

/// The damaged files kept from this one and from its copy, oldest first.
fn damaged(path: &Path) -> Vec<PathBuf> {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return Vec::new();
    };
    let starts = [
        format!("{name}.damaged-"),
        format!("{name}.bak.damaged-"),
    ];
    let Some(Ok(files)) = path.parent().map(fs::read_dir) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = files
        .flatten()
        .filter_map(|file| {
            let name = file.file_name().into_string().ok()?;
            let when = starts.iter().find_map(|start| name.strip_prefix(start))?;
            Some((when.to_owned(), file.path()))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}

/// Takes a damaged file (`path` or its copy) out of the way. Only the name changes.
/// Of the older ones, the first go away. The new one always stays, also if the clock went back.
fn set_aside(path: &Path, file: &Path) -> io::Result<()> {
    let when = chrono::Local::now().format(".damaged-%Y%m%d-%H%M%S-%3f");
    let mut target = beside(file, &when.to_string());
    let mut n = 1;
    while target.exists() {
        n += 1;
        target = beside(file, &format!("{when}-{n}"));
    }
    let mut older = damaged(path);
    insist(WAIT, || fs::rename(file, &target))?;
    older.truncate((older.len() + 1).saturating_sub(KEEP_DAMAGED));
    for old in older {
        let _ = fs::remove_file(old);
    }
    Ok(())
}

/// The saved value, or `None` the first time and after a loss (which leaves a notice about `what`).
/// An error means that the file is there and cannot be read now: nothing may be written over it.
pub(crate) fn load_with<T>(
    path: &Path,
    what: &str,
    parse: impl Fn(&[u8]) -> Option<T>,
) -> Result<Option<T>, String> {
    let _one = IO.lock().unwrap_or_else(|error| error.into_inner());
    let in_use = |_: io::Error| "Another program is using this file. Try again.".to_string();
    let tell = |state| notices::add(&path.with_file_name("notices"), what, state);
    let copy = beside(path, ".bak");
    let main = read(path);
    if let Ok(Some(bytes)) = &main {
        if let Some(value) = parse(bytes) {
            if !matches!(read(&copy), Ok(Some(same)) if same == *bytes) {
                let _ = replace(&copy, bytes, Duration::ZERO);
            }
            return Ok(Some(value));
        }
    }
    let spare = read(&copy);
    let good = match &spare {
        Ok(Some(bytes)) => parse(bytes).map(|value| (bytes, value)),
        _ => None,
    };
    let Some((bytes, value)) = good else {
        let (main, spare) = (main.map_err(in_use)?, spare.map_err(in_use)?);
        if main.is_none() && spare.is_none() {
            return Ok(None);
        }
        if main.is_some() {
            set_aside(path, path).map_err(in_use)?;
        }
        if spare.is_some() {
            set_aside(path, &copy).map_err(in_use)?;
        }
        tell(State::Lost);
        return Ok(None);
    };
    let free = match main {
        Ok(Some(_)) => set_aside(path, path).is_ok(),
        Ok(None) => true,
        Err(_) => false,
    };
    // if the file is held now, the next start puts it back
    if free && replace(path, bytes, Duration::ZERO).is_ok() {
        tell(State::Restored);
    }
    Ok(Some(value))
}

pub(crate) fn load<T: DeserializeOwned>(path: &Path, what: &str) -> Result<Option<T>, String> {
    load_with(path, what, json)
}

pub(crate) fn json<T: DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    serde_json::from_slice(bytes).ok()
}

/// Writes the file and its copy. An error means that the file still has the old value.
pub(crate) fn save_bytes(path: &Path, bytes: &[u8], wait: Duration) -> io::Result<()> {
    let _one = IO.lock().unwrap_or_else(|error| error.into_inner());
    replace(path, bytes, wait)?;
    // a copy left behind is made equal by the next load
    let _ = replace(&beside(path, ".bak"), bytes, wait);
    Ok(())
}

pub(crate) fn save(path: &Path, value: &impl Serialize) -> io::Result<()> {
    save_bytes(path, &serde_json::to_vec_pretty(value)?, WAIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Folders {
        folders: Vec<String>,
    }
    fn folders(name: &str) -> Folders {
        Folders {
            folders: vec![name.into()],
        }
    }
    struct Place {
        folder: tempfile::TempDir,
        path: PathBuf,
    }
    impl Place {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("settings.json");
            Place { folder, path }
        }
        fn load(&self) -> Result<Option<Folders>, String> {
            load(&self.path, "folders")
        }
        fn copy(&self) -> PathBuf {
            beside(&self.path, ".bak")
        }
        fn told(&self) -> Vec<&'static str> {
            let all = notices::list(&self.folder.path().join("notices"));
            all.iter().map(|notice| notice.state.word()).collect()
        }
        fn temps(&self) -> usize {
            let files = fs::read_dir(self.folder.path()).unwrap().flatten();
            files
                .filter(|file| file.path().extension().is_some_and(|ext| ext == "tmp"))
                .count()
        }
    }

    #[test]
    fn the_first_time_there_is_nothing_to_tell() {
        let place = Place::new();
        assert_eq!(place.load(), Ok(None));
        save(&place.path, &folders("A")).unwrap();
        assert_eq!(place.load(), Ok(Some(folders("A"))));
        assert_eq!(fs::read(&place.path).unwrap(), fs::read(place.copy()).unwrap());
        assert!(place.told().is_empty());
        assert_eq!(place.temps(), 0);
    }

    #[test]
    fn a_file_from_an_older_version_gets_its_copy() {
        let place = Place::new();
        fs::write(&place.path, b"\xEF\xBB\xBF{\"folders\":[\"A\"]}").unwrap();
        assert_eq!(place.load(), Ok(Some(folders("A"))));
        assert_eq!(fs::read(&place.path).unwrap(), fs::read(place.copy()).unwrap());
        assert!(place.told().is_empty());
    }

    #[test]
    fn a_damaged_or_missing_file_comes_back_from_the_copy() {
        // what a power cut, a full disk and an antivirus leave behind
        for broken in [&b""[..], &[0; 40], b"{\"folders\":[\"A", b"[]", b"null"] {
            let place = Place::new();
            save(&place.path, &folders("A")).unwrap();
            fs::write(&place.path, broken).unwrap();
            assert_eq!(place.load(), Ok(Some(folders("A"))), "{broken:?}");
            assert_eq!(place.told(), ["restored"]);
            let aside = damaged(&place.path);
            assert_eq!(aside.len(), 1);
            assert_eq!(fs::read(&aside[0]).unwrap(), broken);
            // told once
            assert_eq!(place.load(), Ok(Some(folders("A"))));
            assert_eq!(place.told(), ["restored"]);
        }
        let place = Place::new();
        save(&place.path, &folders("A")).unwrap();
        fs::remove_file(&place.path).unwrap();
        assert_eq!(place.load(), Ok(Some(folders("A"))));
        assert!(place.path.is_file());
        assert_eq!(place.told(), ["restored"]);
    }

    #[test]
    fn a_loss_is_told_and_the_files_are_kept() {
        let place = Place::new();
        save(&place.path, &folders("A")).unwrap();
        fs::write(&place.path, "{").unwrap();
        fs::write(place.copy(), "").unwrap();
        assert_eq!(place.load(), Ok(None));
        assert_eq!(place.told(), ["lost"]);
        assert_eq!(damaged(&place.path).len(), 2);
        assert_eq!(place.load(), Ok(None));
        assert_eq!(place.told(), ["lost"]);
    }

    #[test]
    fn only_the_last_damaged_files_stay() {
        let place = Place::new();
        save(&place.path, &folders("A")).unwrap();
        for n in 0..6 {
            fs::write(&place.path, format!("broken {n}")).unwrap();
            assert_eq!(place.load(), Ok(Some(folders("A"))));
        }
        let kept: Vec<String> = damaged(&place.path)
            .iter()
            .map(|file| fs::read_to_string(file).unwrap())
            .collect();
        assert_eq!(kept, ["broken 3", "broken 4", "broken 5"]);
    }

    #[test]
    fn the_newest_damaged_file_stays_when_the_clock_goes_back() {
        let place = Place::new();
        save(&place.path, &folders("A")).unwrap();
        for day in 1..=3 {
            let name = format!(".damaged-2999010{day}-000000-000");
            fs::write(beside(&place.path, &name), format!("day {day}")).unwrap();
        }
        fs::write(&place.path, "now").unwrap();
        assert_eq!(place.load(), Ok(Some(folders("A"))));
        let kept: Vec<String> = damaged(&place.path)
            .iter()
            .map(|file| fs::read_to_string(file).unwrap())
            .collect();
        assert_eq!(kept, ["now", "day 2", "day 3"]);
    }

    #[test]
    fn a_stop_before_the_switch_keeps_the_old_file() {
        let place = Place::new();
        save(&place.path, &folders("A")).unwrap();
        // the app stopped while it wrote the new file, and then between the file and its copy
        fs::write(beside(&place.path, ".tmp"), "{\"folders\":[\"B").unwrap();
        assert_eq!(place.load(), Ok(Some(folders("A"))));
        replace(&place.path, b"{\"folders\":[\"B\"]}", WAIT).unwrap();
        assert_eq!(place.load(), Ok(Some(folders("B"))));
        assert_eq!(fs::read(&place.path).unwrap(), fs::read(place.copy()).unwrap());
        assert!(place.told().is_empty());
        assert_eq!(place.temps(), 0);
    }

    #[cfg(windows)]
    fn hold(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        let mut options = fs::OpenOptions::new();
        options.read(true).share_mode(0).open(path).unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn a_held_file_is_not_an_empty_file() {
        let place = Place::new();
        fs::write(&place.path, "{\"folders\":[\"A\"]}").unwrap();
        let held = hold(&place.path);
        // no copy yet: an error, never the defaults
        assert!(place.load().is_err());
        assert!(save_bytes(&place.path, b"{}", Duration::ZERO).is_err());
        drop(held);
        assert_eq!(place.load(), Ok(Some(folders("A"))));
        let held = hold(&place.path);
        assert_eq!(place.load(), Ok(Some(folders("A"))));
        drop(held);
        assert!(place.told().is_empty());
        assert!(damaged(&place.path).is_empty());
        assert_eq!(place.temps(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn a_short_hold_does_not_lose_the_write() {
        let place = Place::new();
        save(&place.path, &folders("A")).unwrap();
        let held = hold(&place.path);
        let free = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        save(&place.path, &folders("B")).unwrap();
        free.join().unwrap();
        assert_eq!(place.load(), Ok(Some(folders("B"))));
    }

    #[test]
    fn readers_and_writers_at_the_same_time() {
        let place = Place::new();
        save(&place.path, &folders("0")).unwrap();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..50 {
                        assert!(matches!(place.load(), Ok(Some(_))));
                    }
                });
            }
            for n in 0..25 {
                save(&place.path, &folders(&n.to_string())).unwrap();
            }
        });
        assert_eq!(place.load(), Ok(Some(folders("24"))));
        assert!(place.told().is_empty());
    }
}
