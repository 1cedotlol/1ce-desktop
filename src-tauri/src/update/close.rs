//! Everything that happens in the app before the installer runs: nothing may be cut in the
//! middle, and the next start has to know how the update ended.
use super::{
    flow::{Outside, Package, Step, Stopped, Trouble},
    package, Newer, Outcome,
};
use crate::{
    production_timer, render, safe_file, studio, whatsapp,
    work::{self, Kind},
};
use reqwest::Method;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tauri::{AppHandle, Manager};
use tokio::sync::Notify;

/// The installer, the new version and the copy of the old one.
const ROOM: u64 = 300 * 1024 * 1024;
/// The window gets this long to send its last copy to the Studio, which then waits for it.
const LAST_COPY: Duration = Duration::from_millis(1500);
/// Short work gets this long to end.
const PATIENCE: Duration = Duration::from_secs(5);

pub(super) struct Desktop(pub(super) AppHandle);

impl Desktop {
    /// What runs outside the gate: the Timer and the WhatsApp window wait for the user.
    fn open(&self) -> Vec<Kind> {
        let timer = production_timer::is_recording(&self.0).then_some(Kind::Timer);
        whatsapp::open_now(&self.0).into_iter().chain(timer).collect()
    }

    /// Asks the Studio what it is doing. A Studio that is not open does nothing.
    fn studio(&self, method: Method, route: &str, limit: Duration) -> Vec<Kind> {
        let Some(key) = studio::local_token(&self.0) else {
            return Vec::new();
        };
        let asked = tauri::async_runtime::block_on(async {
            let client = crate::desktop_upload::local_client().ok()?;
            let address = format!("http://127.0.0.1:{}{route}", studio::PORT);
            let request = client.request(method, address).header("X-Studio-Token", key);
            match request.timeout(limit).send().await {
                Ok(answer) => answer.error_for_status().ok()?.json().await.ok(),
                Err(error) if error.is_connect() => Some(Reasons::default()),
                Err(_) => None,
            }
        });
        asked.map_or(vec![Kind::Busy], Reasons::kinds)
    }
}

#[derive(Default, Deserialize)]
struct Reasons {
    motivos: Vec<String>,
}
impl Reasons {
    fn kinds(self) -> Vec<Kind> {
        let kind = |code: &String| match code.as_str() {
            "upload" => Kind::Upload,
            "pitch" => Kind::Pitch,
            "files" => Kind::Files,
            _ => Kind::Busy,
        };
        self.motivos.iter().map(kind).collect()
    }
}

fn in_order(mut kinds: Vec<Kind>) -> Vec<Kind> {
    kinds.sort();
    kinds.dedup();
    kinds
}

impl Outside for Desktop {
    fn blocks(&self) -> Vec<Kind> {
        let mut kinds = work::running();
        // short work ends by itself; the installation waits for it
        kinds.retain(|kind| *kind != Kind::Busy);
        kinds.extend(self.open());
        kinds.extend(self.studio(Method::GET, "/api/app/trabalho", Duration::from_secs(3)));
        in_order(kinds)
    }

    fn space(&self) -> bool {
        let program = std::env::current_exe().ok();
        let folders = [Some(std::env::temp_dir()), program.and_then(|exe| Some(exe.parent()?.into()))];
        let free = folders.iter().flatten().filter_map(|folder: &PathBuf| render::private::free_at(folder));
        free.min().is_none_or(|free| free >= ROOM)
    }

    fn fetch(
        &self,
        newer: &Newer,
        stop: &Notify,
        step: &mut dyn FnMut(Step),
    ) -> Result<Option<Arc<dyn Package>>, Trouble> {
        let app = self.0.clone();
        // without this the icon stays in the tray after the app ends
        let before_exit = move || production_timer::show_tray(&app, false);
        package::fetch(&self.0, newer, stop, step, before_exit)
    }

    fn install(&self, package: &dyn Package, to: &Version) -> Stopped {
        let app = &self.0;
        std::thread::sleep(LAST_COPY);
        let _held = match work::hold(PATIENCE) {
            Ok(held) => held,
            Err(kinds) => return Stopped::Blocked(kinds),
        };
        let mut kinds = self.open();
        if kinds.is_empty() {
            kinds = self.studio(Method::POST, "/api/app/encerrar", Duration::from_secs(10));
        }
        if !kinds.is_empty() {
            return Stopped::Blocked(in_order(kinds));
        }
        production_timer::checkpoint_now(app);
        if let Some(note) = note(app) {
            let attempt = Attempt {
                from: super::installed(),
                to: to.clone(),
            };
            // without the note the update still works, only its result is not told
            let _ = safe_file::replace(&note, &attempt.bytes(), safe_file::WAIT);
        }
        studio::leave(app);
        let trouble = package.run();

        // still here: the installer did not open, so the app goes on as it was
        forget(app);
        sweep(app, &to.to_string());
        production_timer::show_tray(app, true);
        studio::back(app);
        Stopped::Failed(trouble)
    }
}

/// Written right before the installer runs, and read by the next start.
#[derive(Serialize, Deserialize)]
struct Attempt {
    from: Version,
    to: Version,
}
impl Attempt {
    fn bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
    /// How it ended, told by the version that is open now.
    fn outcome(&self, now: &Version) -> Option<Outcome> {
        let version = self.to.to_string();
        match () {
            _ if *now == self.to => Some(Outcome {
                state: "updated",
                message: format!("1CE Desktop was updated to {version}."),
                version,
            }),
            _ if *now == self.from => Some(Outcome {
                state: "failed",
                message: Trouble::Install.says().1,
                version,
            }),
            _ => None,
        }
    }
}

fn note(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_data_dir().ok()?.join("update.json"))
}
pub(super) fn forget(app: &AppHandle) {
    if let Some(note) = note(app) {
        let _ = fs::remove_file(note);
    }
}
pub(super) fn result(app: &AppHandle) -> Option<Outcome> {
    read(&note(app)?, &super::installed())
}
fn read(note: &Path, now: &Version) -> Option<Outcome> {
    let bytes = fs::read(note).ok()?;
    let outcome = safe_file::json::<Attempt>(&bytes).and_then(|attempt| attempt.outcome(now));
    if outcome.is_none() {
        // about another version, or damaged: it says nothing to the user
        let _ = fs::remove_file(note);
    }
    outcome
}

/// The updater leaves the installer in the temporary folder. Removes the one of this version.
pub(super) fn sweep(app: &AppHandle, version: &str) {
    let name = format!("{}-{version}-updater-", app.package_info().name);
    sweep_in(&std::env::temp_dir(), &name);
}
fn sweep_in(temporary: &Path, name: &str) {
    for entry in fs::read_dir(temporary).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_str().is_some_and(|found| found.starts_with(name));
        if ours && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn the_next_start_says_how_it_ended() {
        let folder = tempfile::tempdir().unwrap();
        let note = folder.path().join("update.json");
        let now = super::super::installed();
        let write = |from: &str, to: &str| {
            let (from, to) = (version(from), version(to));
            fs::write(&note, Attempt { from, to }.bytes()).unwrap();
        };
        let current = now.to_string();
        assert!(read(&note, &now).is_none());

        write("0.1.0", &current);
        let updated = read(&note, &now).unwrap();
        assert_eq!((updated.state, &updated.version), ("updated", &current));
        assert_eq!(updated.message, format!("1CE Desktop was updated to {current}."));
        // it stays until the user closes it
        assert!(read(&note, &now).is_some() && note.exists());

        write(&current, "99.0.0");
        let failed = read(&note, &now).unwrap();
        assert_eq!((failed.state, failed.version.as_str()), ("failed", "99.0.0"));
        assert!(failed.message.contains(&current) && !failed.message.contains("99.0.0"));

        // updated by hand to yet another version, or a file that does not open
        write("0.1.0", "0.1.1");
        assert!(read(&note, &now).is_none() && !note.exists());
        fs::write(&note, b"{").unwrap();
        assert!(read(&note, &now).is_none() && !note.exists());
    }

    #[test]
    fn studio_reasons_have_names() {
        let kinds = |text: &str| serde_json::from_str::<Reasons>(text).unwrap().kinds();
        assert!(kinds(r#"{"motivos":[]}"#).is_empty());
        assert_eq!(
            in_order(kinds(r#"{"motivos":["pitch","upload","files","new","busy"]}"#)),
            [Kind::Files, Kind::Upload, Kind::Pitch, Kind::Busy]
        );
    }

    #[test]
    fn removes_only_the_installer_that_was_used() {
        let folder = tempfile::tempdir().unwrap();
        let names = [
            "1CE Desktop-0.2.0-alpha.23-updater-aB1",
            "1CE Desktop-0.2.0-alpha.2-updater-aB1",
            "1CE Desktop-0.2.0-alpha.230-updater-aB1",
            "Other-0.2.0-alpha.23-updater-aB1",
        ];
        for name in names {
            fs::create_dir(folder.path().join(name)).unwrap();
            fs::write(folder.path().join(name).join("setup.exe"), b"x").unwrap();
        }
        sweep_in(folder.path(), "1CE Desktop-0.2.0-alpha.23-updater-");
        let left = names.map(|name| folder.path().join(name).exists());
        assert_eq!(left, [false, true, true, true]);
    }
}
