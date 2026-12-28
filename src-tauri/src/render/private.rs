//! The WAV of a beat that is on 1CE already: the same hidden render as the Export tab, but the
//! project folder is only read. No delivery, no naming, no key, nothing in the music folders.
use super::*;

pub(crate) const NO_FL: &str = "Choose FL Studio in Settings first.";
/// What the render says when FL gives a master and no other track.
pub(crate) const NO_STEMS: &str = "FL Studio did not honor automatic Stems";

/// Says that the folder of a render belongs to a WAV job, which takes what it needs right away.
pub(super) const MARK: &str = "private-render";

/// Takes the working copy, and what a failed render left, out of the private folder.
#[cfg(windows)]
pub(super) struct Scratch<'a>(pub(super) &'a Path);
#[cfg(windows)]
impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        for made in ["render-input", "render-output"] {
            let _ = fs::remove_dir_all(self.0.join(made));
        }
        for entry in fs::read_dir(self.0).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with("partial") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Renders the master WAV, and the stems when asked, to a new private folder. Holds the single
/// export slot of the app meanwhile. `stop` is the caller's own: Cancel in the Export tab does
/// not reach this render.
#[cfg(windows)]
pub(crate) fn render(
    config: &ExportConfig,
    exports: &ExportState,
    project: &Path,
    stems: bool,
    stop: &AtomicBool,
    on_stage: impl Fn(&str),
) -> Result<PathBuf, String> {
    let config = ready(config)?;
    let _turn = exports.reserve_operation()?;
    render_audio_to(
        Output::Private,
        &config,
        project,
        "wav",
        stems,
        stop,
        on_stage,
    )
}
#[cfg(not(windows))]
pub(crate) fn render(
    _: &ExportConfig,
    _: &ExportState,
    _: &Path,
    _: bool,
    _: &AtomicBool,
    _: impl Fn(&str),
) -> Result<PathBuf, String> {
    Err("The export of FL Studio needs Windows.".into())
}

/// The settings of a private render: FL Studio only, the music folders do not matter.
pub(crate) fn ready(config: &ExportConfig) -> Result<ExportConfig, String> {
    let config = ExportConfig {
        mp3_folder: String::new(),
        projects_folder: String::new(),
        ..config.clone()
    };
    if config.executable.is_empty() || validate_config(&config).is_err() {
        return Err(NO_FL.into());
    }
    Ok(config)
}

/// FL Studio rendered without a plugin or a sample of the project that is not on this PC.
pub(crate) fn incomplete(attempt: &Path) -> bool {
    let result = fs::read(attempt.join(PROCESS_RESULT)).unwrap_or_default();
    serde_json::from_slice::<serde_json::Value>(&result)
        .is_ok_and(|result| result["incomplete"] == true)
}

/// The SHA-256 of a regular file.
pub(crate) fn checksum(path: &Path) -> Result<String, String> {
    integrity::fingerprint(path, &AtomicBool::new(false)).map(|print| print.sha256)
}

/// The free space where the renders go, in bytes.
#[cfg(windows)]
pub(crate) fn free() -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let root = exports_private_root().ok()?;
    let root: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    let null = std::ptr::null_mut();
    // SAFETY: `root` ends with a zero and lives longer than the call.
    let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut free, null, null) };
    (ok != 0).then_some(free)
}
#[cfg(not(windows))]
pub(crate) fn free() -> Option<u64> {
    None
}

/// Deletes the private folder of a render that nobody needs anymore. Only a folder that this app
/// made directly inside its own exports folder.
pub(crate) fn remove(attempt: &Path) {
    if let Ok(root) = exports_private_root() {
        remove_in(attempt, &root);
    }
}
/// Deletes the renders that were cut when the app closed. For the start, before any job runs.
pub(crate) fn sweep() {
    if let Ok(root) = exports_private_root() {
        sweep_in(&root);
    }
}
fn sweep_in(root: &Path) {
    for attempt in fs::read_dir(root).into_iter().flatten().flatten() {
        if attempt.path().join(MARK).is_file() {
            remove_in(&attempt.path(), root);
        }
    }
}
fn remove_in(attempt: &Path, root: &Path) {
    let Ok(attempt) = regular_path(attempt, true) else {
        return;
    };
    let ours = attempt
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("1ce-attempt-"));
    if ours && attempt.parent() == Some(root) {
        let _ = fs::remove_dir_all(attempt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_only_its_own_attempts() {
        let root = tempfile::tempdir().unwrap();
        let root = regular_path(root.path(), true).unwrap();
        let make = |name: &str| {
            let folder = root.join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("master.wav"), b"x").unwrap();
            folder
        };
        let attempt = make("1ce-attempt-1");
        let other = make("beats");
        let deep = make("1ce-attempt-2/1ce-attempt-3");
        remove_in(&attempt, &root);
        remove_in(&other, &root);
        remove_in(&deep, &root);
        remove_in(&root, &root);
        assert!(!attempt.exists());
        assert!(other.exists() && deep.exists());
    }

    #[test]
    fn a_cut_render_goes_away_and_an_export_stays() {
        let root = tempfile::tempdir().unwrap();
        let root = regular_path(root.path(), true).unwrap();
        for name in ["1ce-attempt-1", "1ce-attempt-2"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        fs::write(root.join("1ce-attempt-1").join(MARK), b"").unwrap();
        sweep_in(&root);
        assert!(!root.join("1ce-attempt-1").exists());
        assert!(root.join("1ce-attempt-2").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_render_keeps_only_the_diagnostics() {
        let attempt = tempfile::tempdir().unwrap();
        let at = |name: &str| attempt.path().join(name);
        fs::create_dir_all(at("render-input/samples")).unwrap();
        fs::write(at("render-input/samples/kick.wav"), b"x").unwrap();
        fs::create_dir(at("render-output")).unwrap();
        for name in ["partial_Kick.wav", "process-result.json", "master.wav"] {
            fs::write(at(name), b"x").unwrap();
        }
        drop(Scratch(attempt.path()));
        let mut left: Vec<_> = fs::read_dir(attempt.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["master.wav", "process-result.json"]);
    }

    #[test]
    fn needs_fl_studio() {
        let refused = |config: &ExportConfig| ready(config).err();
        assert_eq!(refused(&ExportConfig::default()), Some(NO_FL.into()));
    }
}
