use crate::work::{self, Kind};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

static BUSY: AtomicBool = AtomicBool::new(false);
/// The queue, and the app kept open until it is free again.
pub(crate) struct Reservation(#[allow(dead_code)] work::Running);
impl Drop for Reservation {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}
pub(crate) fn busy() -> bool {
    BUSY.load(Ordering::Acquire)
}
pub(crate) fn reserve(kind: Kind) -> Result<Reservation, String> {
    let running = work::begin(kind)?;
    BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map_err(|_| "Another queue operation is running".to_string())?;
    Ok(Reservation(running))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioInput {
    path: String,
    title: String,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioJob {
    path: String,
    title: String,
    state: String,
    progress: Option<u8>,
    analysis: Option<crate::key::Analysis>,
    error: Option<String>,
}
#[derive(Default)]
pub struct AudioState {
    jobs: Arc<Mutex<Vec<AudioJob>>>,
    running: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStatus {
    running: bool,
    jobs: Vec<AudioJob>,
}
#[tauri::command]
pub fn audio_analysis_status(state: tauri::State<AudioState>) -> Result<AudioStatus, String> {
    Ok(AudioStatus {
        running: state.running.load(Ordering::Acquire),
        jobs: state.jobs.lock().map_err(|e| e.to_string())?.clone(),
    })
}
#[tauri::command]
pub fn cancel_audio_analysis(state: tauri::State<AudioState>) {
    state.cancel.store(true, Ordering::Release);
}
fn audio_path(path: &str) -> Result<std::path::PathBuf, String> {
    let p = Path::new(path);
    if !p
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mp3") || e.eq_ignore_ascii_case("wav"))
    {
        return Err("Only MP3 and WAV files are supported".into());
    }
    crate::render::regular_path(p, false)
}
#[tauri::command]
pub fn start_audio_analysis(
    state: tauri::State<AudioState>,
    inputs: Vec<AudioInput>,
    template: String,
) -> Result<(), String> {
    start_analysis(&state, inputs, template)
}
fn start_analysis(
    state: &AudioState,
    inputs: Vec<AudioInput>,
    template: String,
) -> Result<(), String> {
    if inputs.is_empty() || inputs.len() > 250 {
        return Err("Choose between 1 and 250 audio files".into());
    }
    let _ = template;
    let reservation = reserve(Kind::Analysis)?;
    let mut seen = std::collections::HashSet::new();
    let mut list = Vec::new();
    for input in inputs {
        let canonical = audio_path(&input.path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| input.path.clone());
        if !seen.insert(canonical.to_lowercase()) {
            return Err("Audio file occurs twice".into());
        }
        list.push(AudioJob {
            path: canonical,
            title: input.title,
            state: "queued".into(),
            progress: None,
            analysis: None,
            error: None,
        });
    }
    *state.jobs.lock().map_err(|e| e.to_string())? = list;
    state.cancel.store(false, Ordering::Release);
    state.running.store(true, Ordering::Release);
    let jobs = state.jobs.clone();
    let running = state.running.clone();
    let cancel = state.cancel.clone();
    let spawned = std::thread::Builder::new()
        .name("1ce-audio-analysis".into())
        .spawn(move || {
            struct Reset(Arc<AtomicBool>);
            impl Drop for Reset {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _reservation = reservation;
            let _reset = Reset(running);
            run_jobs(&jobs, &cancel, |path, progress| {
                crate::key::analyze_with_progress(path, &cancel, progress)
            });
        });
    if let Err(e) = spawned {
        state.running.store(false, Ordering::Release);
        return Err(e.to_string());
    }
    Ok(())
}
fn run_jobs<F>(jobs: &Mutex<Vec<AudioJob>>, cancel: &AtomicBool, analyze: F)
where
    F: Fn(&Path, &dyn Fn(u8)) -> Result<crate::key::Analysis, String>,
{
    let count = jobs.lock().map(|j| j.len()).unwrap_or(0);
    for index in 0..count {
        if cancel.load(Ordering::Acquire) {
            if let Ok(mut j) = jobs.lock() {
                for item in j.iter_mut().skip(index) {
                    item.state = "cancelled".into();
                    item.error = Some("Cancelled".into());
                }
            }
            break;
        }
        let (path, title) = match jobs.lock() {
            Ok(j) => (j[index].path.clone(), j[index].title.clone()),
            Err(_) => break,
        };
        let checked = audio_path(&path);
        if checked.is_ok() && crate::naming::title_key(&title).is_some() {
            if let Ok(mut j) = jobs.lock() {
                j[index].state = "title_key".into();
                j[index].progress = Some(100);
            }
            continue;
        }
        if let Ok(mut j) = jobs.lock() {
            j[index].state = "analyzing".into();
        }
        let result = checked.and_then(|p| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                analyze(&p, &|progress| {
                    if let Ok(mut j) = jobs.lock() {
                        j[index].progress = Some(progress);
                    }
                })
            }))
            .unwrap_or_else(|_| Err("Audio analyzer stopped unexpectedly".into()))
        });
        if let Ok(mut j) = jobs.lock() {
            let item = &mut j[index];
            match result {
                Ok(a) => {
                    item.state = "completed".into();
                    item.analysis = Some(a);
                }
                Err(e) => {
                    item.state = if cancel.load(Ordering::Acquire) {
                        "cancelled"
                    } else {
                        "failed"
                    }
                    .into();
                    item.error = Some(e);
                }
            }
        }
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameInput {
    path: String,
    new_name: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameResult {
    path: String,
    new_path: Option<String>,
    error: Option<String>,
}
fn rename_one(input: &RenameInput) -> Result<String, String> {
    crate::rename::valid_name(&input.new_name)?;
    let source = audio_path(&input.path)?;
    let ext = source.extension().ok_or("Missing extension")?;
    let old_title = source
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Unsupported filename")?;
    if let Some(key) = crate::naming::title_key(old_title) {
        if crate::naming::title_key(&input.new_name) != Some(key) {
            return Err("Preserve the key provided in the original title".into());
        }
    }
    let mut filename = std::ffi::OsString::from(&input.new_name);
    filename.push(".");
    filename.push(ext);
    let dest = source.with_file_name(filename);
    if source == dest {
        return Ok(source.to_string_lossy().into_owned());
    }
    crate::rename::move_no_replace(&source, &dest)?;
    Ok(dest.to_string_lossy().into_owned())
}
#[tauri::command]
pub fn rename_audio_files(inputs: Vec<RenameInput>) -> Result<Vec<RenameResult>, String> {
    if inputs.is_empty() || inputs.len() > 250 {
        return Err("Choose between 1 and 250 audio files".into());
    }
    let _reservation = reserve(Kind::Files)?;
    Ok(inputs
        .iter()
        .map(|i| match rename_one(i) {
            Ok(p) => RenameResult {
                path: i.path.clone(),
                new_path: Some(p),
                error: None,
            },
            Err(e) => RenameResult {
                path: i.path.clone(),
                new_path: None,
                error: Some(e),
            },
        })
        .collect())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn rename_keeps_bytes_extension_and_rejects_collisions() {
        let dir = std::env::temp_dir().join(format!("onece-audio-rename-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("demo.wav");
        let target = dir.join("name.v1.wav");
        std::fs::write(&source, b"original bytes").unwrap();
        std::fs::write(&target, b"existing").unwrap();
        let input = RenameInput {
            path: source.to_string_lossy().into_owned(),
            new_name: "name.v1".into(),
        };
        assert!(rename_one(&input).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"existing");
        std::fs::remove_file(&target).unwrap();
        let result = rename_one(&input).unwrap();
        assert_eq!(std::fs::read(result).unwrap(), b"original bytes");
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn rejects_changing_explicit_title_key() {
        let dir = std::env::temp_dir().join(format!("onece-audio-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("beat 140 e.wav");
        std::fs::write(&source, b"audio").unwrap();
        let input = RenameInput {
            path: source.to_string_lossy().into_owned(),
            new_name: "beat 140 em".into(),
        };
        assert!(rename_one(&input).is_err());
        assert!(source.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn batch_reports_bad_file_and_continues() {
        let state = AudioState::default();
        let good = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic-a440.mp3");
        let bad = good.with_file_name("not-present.mp3");
        start_analysis(
            &state,
            vec![
                AudioInput {
                    path: bad.to_string_lossy().into_owned(),
                    title: "bad".into(),
                },
                AudioInput {
                    path: good.to_string_lossy().into_owned(),
                    title: "good".into(),
                },
            ],
            String::new(),
        )
        .unwrap();
        assert!(reserve(Kind::Files).is_err());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while state.running.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let jobs = state.jobs.lock().unwrap();
        assert_eq!(jobs[0].state, "failed");
        assert!(jobs[0].error.is_some());
        assert_eq!(jobs[1].state, "completed");
        assert!(jobs[1].analysis.is_some());
    }
    #[test]
    fn title_key_skips_analyzer_and_cancel_marks_remaining() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/synthetic-a440.mp3")
            .to_string_lossy()
            .into_owned();
        let job = |title: &str| AudioJob {
            path: path.clone(),
            title: title.into(),
            state: "queued".into(),
            progress: None,
            analysis: None,
            error: None,
        };
        let jobs = Mutex::new(vec![
            job("blesses 140 e @tofdidthat"),
            job("unlabelled"),
            job("remaining"),
        ]);
        let cancel = AtomicBool::new(false);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        run_jobs(&jobs, &cancel, |_, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            cancel.store(true, Ordering::Release);
            Err("Cancelled".into())
        });
        let j = jobs.lock().unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(j[0].state, "title_key");
        assert!(j[0].analysis.is_none());
        assert_eq!(j[0].progress, Some(100));
        assert_eq!(j[1].state, "cancelled");
        assert_eq!(j[2].state, "cancelled");
    }
    #[test]
    fn audio_preview_preserves_ambiguous_words_and_explicit_key() {
        for title in ["beat ab melody 140 @producer", "my am radio 140 @producer"] {
            let p = crate::naming::preview_audio_title(
                title,
                Some("F#m"),
                crate::naming::DEFAULT_TEMPLATE,
            )
            .unwrap();
            assert!(p
                .proposed
                .contains(if title.contains(" ab ") { "ab" } else { "am" }));
        }
        let p = crate::naming::preview_audio_title(
            "blesses 140 e @tofdidthat",
            Some("F#m"),
            crate::naming::DEFAULT_TEMPLATE,
        )
        .unwrap();
        assert_eq!(p.key.as_deref(), Some("E"));
        assert!(p.mode.is_none());
    }
    #[test]
    fn real_mp3_decodes_and_cancel_is_honored() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic-a440.mp3");
        let original = std::fs::read(&path).unwrap();
        let cancel = AtomicBool::new(false);
        let result = crate::key::analyze_with_progress(&path, &cancel, |_| {}).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(result.analyzed_seconds > 3.0);
        assert!(!result.auto_rename_allowed);
        cancel.store(true, Ordering::Release);
        assert!(crate::key::analyze(&path, &cancel).is_err());
    }
}
