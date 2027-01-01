//! Notices about the user's files: one small file per notice, kept until the user clicks "Got it".
//! The Studio writes here too (studio/guarda.py `avisar`, through STUDIO_AVISOS).
use crate::{job_store::now, safe_file};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Manager};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum State {
    /// It came back from its copy.
    Restored,
    /// Neither the file nor its copy opened: it started empty.
    Lost,
}
#[cfg(test)]
impl State {
    pub(crate) fn word(self) -> &'static str {
        match self {
            State::Restored => "restored",
            State::Lost => "lost",
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    what: String,
    state: State,
    at: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct Notice {
    id: String,
    what: String,
    pub(crate) state: State,
    message: String,
    at: u64,
}

/// What the file holds and what to do when it is lost.
fn about(what: &str) -> (&'static str, &'static str) {
    match what {
        "signin" => (
            "Your 1CE sign-in and connected accounts",
            "Sign in again in Settings.",
        ),
        "folders" => (
            "Your folders and Studio settings",
            "Add your folders again in Settings.",
        ),
        "pitch" => ("Your Pitch contacts and history", ""),
        "names" => ("Your name review", ""),
        "songs" => ("Your answers about songs", ""),
        "stems" => ("Your stems review", ""),
        "moves" => ("Your transfer history", ""),
        "export" => ("Your export settings", "Check them in Settings."),
        "timer" => ("Your production timer history", ""),
        "apps" => ("Your connected apps settings", "Check them in Settings."),
        "screen" => ("Your posts, templates and view settings", ""),
        "tasks" => ("The position of the Tasks bar", ""),
        _ => ("Some app data", ""),
    }
}

fn message(what: &str, state: State) -> String {
    let (subject, next) = about(what);
    let text = match state {
        State::Restored => {
            format!("{subject} could not be read. 1CE Desktop restored the last saved copy.")
        }
        State::Lost => {
            format!("{subject} could not be read and no good copy was found. {next}")
        }
    };
    text.trim_end().to_owned()
}

pub(crate) fn folder(app: &AppHandle) -> Result<PathBuf, String> {
    let data = app.path().app_data_dir();
    data.map(|data| data.join("notices"))
        .map_err(|_| "The app data folder is unavailable.".into())
}

/// Leaves one notice. An equal one that the user has not seen yet is enough.
pub(crate) fn add(folder: &Path, what: &str, state: State) {
    let same = |notice: &Notice| notice.what == what && notice.state == state;
    if list(folder).iter().any(same) {
        return;
    }
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let mut random = [0u8; 4];
    let _ = getrandom::fill(&mut random);
    let random = u32::from_le_bytes(random);
    let file = folder.join(format!("{}-{random:08x}.json", time.as_millis()));
    let saved = Saved {
        what: what.into(),
        state,
        at: now(),
    };
    if let Ok(bytes) = serde_json::to_vec(&saved) {
        let _ = safe_file::replace(&file, &bytes, Duration::from_millis(200));
    }
}

/// Oldest first. A notice that does not open is left out.
pub(crate) fn list(folder: &Path) -> Vec<Notice> {
    let Ok(files) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut all: Vec<Notice> = files
        .flatten()
        .filter_map(|file| {
            let name = file.file_name().into_string().ok()?;
            let id = name.strip_suffix(".json").filter(|id| valid(id))?;
            let saved: Saved = safe_file::json(&fs::read(file.path()).ok()?)?;
            Some(Notice {
                id: id.into(),
                message: message(&saved.what, saved.state),
                what: saved.what,
                state: saved.state,
                at: saved.at,
            })
        })
        .collect();
    all.sort_by(|a, b| a.id.cmp(&b.id));
    all
}

/// `<milliseconds>-<8 hex digits>`: nothing else is accepted from the page as a file name.
fn valid(id: &str) -> bool {
    id.split_once('-').is_some_and(|(time, random)| {
        (1..=16).contains(&time.len())
            && time.bytes().all(|byte| byte.is_ascii_digit())
            && random.len() == 8
            && random.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

fn seen(folder: &Path, ids: &[String]) -> Result<(), String> {
    for id in ids.iter().filter(|id| valid(id)) {
        match fs::remove_file(folder.join(format!("{id}.json"))) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err("Could not dismiss this notice. Try again.".into());
            }
            _ => {}
        }
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn data_notices(app: AppHandle) -> Vec<Notice> {
    folder(&app).map_or_else(|_| Vec::new(), |folder| list(&folder))
}

#[tauri::command]
pub(crate) fn data_notices_seen(app: AppHandle, ids: Vec<String>) -> Result<(), String> {
    seen(&folder(&app)?, &ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_stays_until_it_is_seen() {
        let place = tempfile::tempdir().unwrap();
        let folder = place.path().join("notices");
        assert!(list(&folder).is_empty());
        add(&folder, "signin", State::Lost);
        std::thread::sleep(Duration::from_millis(5));
        add(&folder, "timer", State::Restored);
        add(&folder, "timer", State::Restored);
        let all = list(&folder);
        assert_eq!(all.len(), 2);
        assert_eq!(
            all[0].message,
            "Your 1CE sign-in and connected accounts could not be read and no good copy was found. \
             Sign in again in Settings."
        );
        assert_eq!(
            all[1].message,
            "Your production timer history could not be read. 1CE Desktop restored the last saved copy."
        );
        let sent = serde_json::to_value(&all[0]).unwrap();
        assert_eq!((&sent["what"], &sent["state"]), (&"signin".into(), &"lost".into()));
        assert!(sent["at"].as_u64().unwrap() > 1_700_000_000);

        seen(&folder, &[all[0].id.clone()]).unwrap();
        seen(&folder, &[all[0].id.clone()]).unwrap();
        let left = list(&folder);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].what, "timer");
        add(&folder, "signin", State::Lost);
        assert_eq!(list(&folder).len(), 2, "a new loss after Got it is told again");
    }

    #[test]
    fn reads_what_the_studio_writes() {
        // studio/guarda.py avisar(): the same name and fields, with indentation
        let folder = tempfile::tempdir().unwrap();
        let saved = "{\n \"what\": \"stems\",\n \"state\": \"restored\",\n \"at\": 1798812000\n}";
        fs::write(folder.path().join("1798812000123-0a1b2c3d.json"), saved).unwrap();
        fs::write(folder.path().join("1798812000124-0a1b2c3d.json"), "{").unwrap();
        fs::write(folder.path().join("1798812000125-0a1b2c3d.json.77.tmp"), saved).unwrap();
        fs::write(folder.path().join("other.json"), saved).unwrap();
        let all = list(folder.path());
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].what.as_str(), all[0].at), ("stems", 1798812000));
    }

    #[test]
    fn the_page_cannot_name_another_file() {
        let place = tempfile::tempdir().unwrap();
        let folder = place.path().join("notices");
        fs::create_dir(&folder).unwrap();
        let other = place.path().join("export-config.json");
        fs::write(&other, "{}").unwrap();
        for id in ["../export-config", "..\\export-config", "", "-", "1-0a1b2c3", "1-0a1b2c3d/"] {
            assert!(!valid(id), "{id}");
            seen(&folder, &[id.into()]).unwrap();
        }
        assert!(other.is_file());
    }
}
