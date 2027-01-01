use super::{
    missing::{self, Missing},
    *,
};
use std::sync::{Arc, Mutex};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportJob {
    pub folder: String,
    pub state: String,
    pub message: String,
    pub output: Option<String>,
    pub audio_exported: bool,
    pub upload_ready: bool,
    pub key_analysis: Option<crate::key::Analysis>,
    pub key_progress: Option<u8>,
    pub delivery: Option<super::finalize::Receipt>,
    /// What FL Studio could not load, so it is not in the audio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing: Option<Missing>,
}

const HELD: &str = "Nothing was delivered or uploaded. Fix the project in FL Studio and export it again, or finish the export to use this audio as it is.";

impl ExportJob {
    /// The end of a row that has its audio. Without a sound of the project nothing is delivered
    /// by itself: the files would look ready, and the delivery moves the project.
    fn settle(&mut self, state: &str, message: &str) {
        let held = self.missing.is_some() && state != "cancelled";
        self.state = if held { "incomplete" } else { state }.into();
        self.message = match &self.missing {
            None => message.into(),
            Some(missing) if held => format!("{} {HELD}", missing.sentence()),
            Some(missing) => format!("{}. {}", message.trim_end_matches('.'), missing.sentence()),
        };
    }
}
#[derive(Default)]
pub struct ExportState {
    jobs: Arc<Mutex<Vec<ExportJob>>>,
    running: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

struct BatchReset {
    running: Arc<AtomicBool>,
    jobs: Arc<Mutex<Vec<ExportJob>>>,
}
pub(crate) fn active(state: &str) -> bool {
    matches!(
        state,
        "queued"
            | "preparing_source"
            | "rendering"
            | "validating"
            | "key_queued"
            | "analyzing"
            | "preparing_delivery"
            | "delivering"
    )
}
fn fail_active(jobs: &Mutex<Vec<ExportJob>>, reason: &str) {
    if let Ok(mut list) = jobs.lock() {
        for job in list.iter_mut().filter(|j| active(&j.state)) {
            job.state = "failed".into();
            job.message = reason.into();
        }
    }
}
impl Drop for BatchReset {
    fn drop(&mut self) {
        fail_active(
            &self.jobs,
            "Export worker stopped unexpectedly; partial files were retained",
        );
        // Publish idle only after all old workers are joined and old job cleanup ends.
        self.running.store(false, Ordering::Release);
    }
}
pub(crate) fn same_folder(a: &str, b: &str) -> bool {
    let key = |p: &str| p.replace('\\', "/").trim_end_matches('/').to_lowercase();
    key(a) == key(b)
}
fn update(jobs: &Mutex<Vec<ExportJob>>, index: usize, stage: &str, message: &str) {
    if let Ok(mut list) = jobs.lock() {
        if let Some(job) = list.get_mut(index) {
            job.state = stage.into();
            job.message = message.into();
        }
    }
}
fn settle(jobs: &Mutex<Vec<ExportJob>>, index: usize, state: &str, message: &str) {
    if let Ok(mut list) = jobs.lock() {
        if let Some(job) = list.get_mut(index) {
            job.settle(state, message);
        }
    }
}

pub(super) struct Operation {
    _reservation: crate::audio_queue::Reservation,
    running: Arc<AtomicBool>,
    jobs: Arc<Mutex<Vec<ExportJob>>>,
    pub(super) cancel: Arc<AtomicBool>,
}
impl Operation {
    pub(super) fn status(&self, attempt: &Path, state: &str, message: &str, ready: bool) {
        if let Ok(mut list) = self.jobs.lock() {
            if let Some(job) = list
                .iter_mut()
                .find(|j| j.output.as_deref() == Some(attempt.to_string_lossy().as_ref()))
            {
                job.state = state.into();
                job.message = message.into();
                job.upload_ready = ready;
                if !ready {
                    job.delivery = None;
                }
            }
        }
    }
}
impl Operation {
    pub(super) fn receipt(&self, attempt: &Path, receipt: &super::finalize::Receipt) {
        if let Ok(mut list) = self.jobs.lock() {
            if let Some(job) = list
                .iter_mut()
                .find(|j| j.output.as_deref() == Some(attempt.to_string_lossy().as_ref()))
            {
                job.state = "delivered".into();
                job.message = "Final files verified · reviewed key · ready for upload".into();
                if let Some(missing) = &job.missing {
                    job.message = format!("{}. {}", job.message, missing.sentence());
                }
                job.upload_ready = true;
                job.delivery = Some(receipt.clone());
            }
        }
    }
}
impl Drop for Operation {
    fn drop(&mut self) {
        fail_active(
            &self.jobs,
            "Delivery interrupted; staged files retained for resume",
        );
        self.running.store(false, Ordering::Release);
    }
}
impl ExportState {
    pub(super) fn reserve_operation(&self) -> Result<Operation, String> {
        let reservation = crate::audio_queue::reserve(crate::work::Kind::Export)?;
        self.running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "Wait for the current export/delivery to finish")?;
        self.cancel.store(false, Ordering::Release);
        Ok(Operation {
            _reservation: reservation,
            running: self.running.clone(),
            jobs: self.jobs.clone(),
            cancel: self.cancel.clone(),
        })
    }
    /// Rows and the batch flag, for exports that connected apps ask for.
    pub(crate) fn snapshot(&self) -> (Vec<ExportJob>, bool) {
        let jobs = self.jobs.lock().map(|l| l.clone()).unwrap_or_default();
        (jobs, self.running.load(Ordering::Acquire))
    }
    pub(crate) fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportInput {
    folder: String,
    expected_file: String,
    title: String,
}
impl ExportInput {
    pub(crate) fn new(folder: String, expected_file: String, title: String) -> Self {
        Self {
            folder,
            expected_file,
            title,
        }
    }
}

#[tauri::command]
pub fn export_jobs(state: tauri::State<ExportState>) -> Result<Vec<ExportJob>, String> {
    Ok(state.jobs.lock().map_err(|e| e.to_string())?.clone())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportStatus {
    jobs: Vec<ExportJob>,
    running: bool,
}
#[tauri::command]
pub fn export_status(state: tauri::State<ExportState>) -> Result<ExportStatus, String> {
    let list = state.jobs.lock().map_err(|e| e.to_string())?;
    Ok(ExportStatus {
        jobs: list.clone(),
        running: state.running.load(Ordering::Acquire),
    })
}

#[tauri::command]
pub fn cancel_export(state: tauri::State<ExportState>) {
    state.cancel.store(true, Ordering::Release);
}

#[tauri::command]
pub fn start_export(
    app: tauri::AppHandle,
    state: tauri::State<ExportState>,
    inputs: Vec<ExportInput>,
    format: String,
    stems: bool,
    template: String,
) -> Result<(), String> {
    if inputs.is_empty() || inputs.len() > 250 {
        return Err("Choose between 1 and 250 projects".into());
    }
    if !matches!(format.as_str(), "wav" | "mp3" | "both") {
        return Err("Unsupported export format".into());
    }
    if !template.contains("{key}") {
        return Err("Naming template must include {key} for automatic scale naming".into());
    }
    let config = get_export_config(app.clone())?;
    if config.executable.is_empty() {
        return Err("Choose FL Studio in Settings".into());
    }
    validate_config(&config)?;
    output_layout(&config)?;
    let mut sources = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for input in &inputs {
        let plan = preview_export_plan(
            app.clone(),
            input.folder.clone(),
            input.expected_file.clone(),
            format.clone(),
            stems,
        )?;
        if !seen.insert(plan.project.clone()) {
            return Err("A project occurs twice in the queue".into());
        }
        let metadata = fs::metadata(&plan.project).map_err(|e| e.to_string())?;
        sources.push((
            plan.project,
            metadata.len(),
            metadata.modified().map_err(|e| e.to_string())?,
        ));
    }
    let reservation = crate::audio_queue::reserve(crate::work::Kind::Export)?;
    if state
        .running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("An export batch is already running".into());
    }
    state.cancel.store(false, Ordering::Release);
    let jobs = state.jobs.clone();
    let running = state.running.clone();
    let cancel = state.cancel.clone();
    let mut guard = match jobs.lock() {
        Ok(guard) => guard,
        Err(e) => {
            state.running.store(false, Ordering::Release);
            return Err(e.to_string());
        }
    };
    // New rows come first so the worker can address them by index; finished rows of other
    // beats stay after them, so exporting one beat keeps earlier results visible.
    let earlier: Vec<ExportJob> = std::mem::take(&mut *guard)
        .into_iter()
        .filter(|job| !inputs.iter().any(|i| same_folder(&i.folder, &job.folder)))
        .take(250)
        .collect();
    *guard = inputs
        .iter()
        .map(|i| ExportJob {
            folder: i.folder.clone(),
            state: "queued".into(),
            message: "Queued".into(),
            output: None,
            audio_exported: false,
            upload_ready: false,
            key_analysis: None,
            key_progress: None,
            delivery: None,
            missing: None,
        })
        .chain(earlier)
        .collect();
    drop(guard);
    let worker = std::thread::Builder::new()
        .name("1ce-export".into())
        .spawn(move || {
            let _reservation = reservation;
            let _reset = BatchReset {
                running,
                jobs: jobs.clone(),
            };
            let title_keys: Vec<_> = inputs
                .iter()
                .map(|i| crate::naming::title_key(&i.title))
                .collect();
            let result = run_batch_with_titles(
                &sources,
                &jobs,
                &cancel,
                stems,
                &title_keys,
                |index, folder, (root, mode)| {
                    update(&jobs, index, "delivering", "Delivering with key from title");
                    let receipt = super::finalize::automatic(
                        &config,
                        super::finalize::Request {
                            attempt: folder.to_path_buf(),
                            title: inputs[index].title.clone(),
                            template: template.clone(),
                            key: super::finalize::ReviewedKey {
                                root: root.clone(),
                                mode: mode.clone().unwrap_or_default(),
                                confirmed: true,
                                source: "title".into(),
                            },
                        },
                        &cancel,
                    )?;
                    if let Ok(mut list) = jobs.lock() {
                        let job = &mut list[index];
                        job.state = "delivered".into();
                        job.message = "Named files delivered with key from title".into();
                        job.upload_ready = true;
                        job.delivery = Some(receipt);
                    }
                    Ok(())
                },
                |index, folder, analysis| {
                    let candidate = analysis
                        .candidate
                        .as_ref()
                        .ok_or("Key inconclusive; choose a scale before final delivery")?;
                    update(
                        &jobs,
                        index,
                        "delivering",
                        "Applying detected scale and delivering named copies…",
                    );
                    let receipt = super::finalize::automatic(
                        &config,
                        super::finalize::Request {
                            attempt: folder.to_path_buf(),
                            title: inputs[index].title.clone(),
                            template: template.clone(),
                            key: super::finalize::ReviewedKey {
                                root: candidate.root.clone(),
                                mode: candidate.mode.clone(),
                                confirmed: true,
                                source: String::new(),
                            },
                        },
                        &cancel,
                    )?;
                    if let Ok(mut list) = jobs.lock() {
                        let job = &mut list[index];
                        job.state = "delivered".into();
                        job.message = "100% · named files delivered with detected scale".into();
                        job.upload_ready = true;
                        job.delivery = Some(receipt);
                    }
                    Ok(())
                },
                |_, source, stage| {
                    #[cfg(windows)]
                    {
                        render_audio(&config, source, &format, stems, &cancel, stage)
                    }
                    #[cfg(not(windows))]
                    {
                        let _ = (&config, source, &format, stage);
                        Err("Export requires Windows".into())
                    }
                },
            );
            if let Err(error) = result {
                fail_active(&jobs, &error);
            }
        });
    if let Err(e) = worker {
        fail_active(&state.jobs, "Could not start export worker");
        state.running.store(false, Ordering::Release);
        return Err(e.to_string());
    }
    Ok(())
}

type Source = (PathBuf, u64, SystemTime);
#[cfg(test)]
fn run_batch(
    sources: &[Source],
    jobs: &Arc<Mutex<Vec<ExportJob>>>,
    cancel: &AtomicBool,
    stems: bool,
    render: impl FnMut(usize, &Path, &dyn Fn(&str)) -> Result<PathBuf, String>,
) -> Result<(), String> {
    run_batch_finish(sources, jobs, cancel, stems, |_, _, _| Ok(()), render)
}
#[cfg(test)]
fn run_batch_finish(
    sources: &[Source],
    jobs: &Arc<Mutex<Vec<ExportJob>>>,
    cancel: &AtomicBool,
    stems: bool,
    finish: impl Fn(usize, &Path, &crate::key::Analysis) -> Result<(), String> + Sync,
    render: impl FnMut(usize, &Path, &dyn Fn(&str)) -> Result<PathBuf, String>,
) -> Result<(), String> {
    run_batch_with_titles(
        sources,
        jobs,
        cancel,
        stems,
        &[],
        |_, _, _| Ok(()),
        finish,
        render,
    )
}
fn run_batch_with_titles(
    sources: &[Source],
    jobs: &Arc<Mutex<Vec<ExportJob>>>,
    cancel: &AtomicBool,
    stems: bool,
    title_keys: &[Option<(String, Option<String>)>],
    finish_title: impl Fn(usize, &Path, &(String, Option<String>)) -> Result<(), String> + Sync,
    finish: impl Fn(usize, &Path, &crate::key::Analysis) -> Result<(), String> + Sync,
    mut render: impl FnMut(usize, &Path, &dyn Fn(&str)) -> Result<PathBuf, String>,
) -> Result<(), String> {
    super::pipeline::run(
        sources.len(),
        cancel,
        |index| {
            let (source, size, modified) = &sources[index];
            let unchanged = fs::metadata(source)
                .is_ok_and(|m| m.len() == *size && m.modified().ok() == Some(*modified));
            let newest = source.parent().and_then(|folder| {
                crate::scanner::inspect_folder(folder, crate::naming::DEFAULT_TEMPLATE).project_file
            });
            if !unchanged || newest.as_deref() != source.file_name().and_then(|s| s.to_str()) {
                update(
                    jobs,
                    index,
                    "failed",
                    "Project changed or a newer FLP appeared after the batch started; scan again",
                );
                return None;
            }
            update(jobs, index, "rendering", "Rendering in FL Studio…");
            match render(index, source, &|stage| {
                if stage == "retrying" {
                    update(
                        jobs,
                        index,
                        "rendering",
                        "FL Studio stopped during startup; retrying safely…",
                    )
                } else {
                    update(
                        jobs,
                        index,
                        stage,
                        match stage {
                            "preparing_source" => "Preparing protected working copy...",
                            "rendering" => "Rendering in FL Studio...",
                            _ => "Checking generated audio...",
                        },
                    )
                }
            }) {
                Ok(folder) => {
                    if let Ok(mut list) = jobs.lock() {
                        let job = &mut list[index];
                        let has_title_key = title_keys.get(index).is_some_and(Option::is_some);
                        job.state = if has_title_key {
                            "preparing_delivery"
                        } else {
                            "key_queued"
                        }
                        .into();
                        job.audio_exported = true;
                        job.key_progress = if has_title_key { None } else { Some(0) };
                        job.message = if has_title_key {
                            "Audio validated · using key from title"
                        } else {
                            "Audio validated · waiting for Find Key"
                        }
                        .into();
                        job.output = Some(folder.to_string_lossy().into_owned());
                        job.missing = missing::of(&folder);
                    }
                    Some(folder)
                }
                Err(error) => {
                    update(
                        jobs,
                        index,
                        if cancel.load(Ordering::Acquire) {
                            "cancelled"
                        } else {
                            "failed"
                        },
                        &error,
                    );
                    None
                }
            }
        },
        |index, folder| {
            let held = jobs
                .lock()
                .is_ok_and(|list| list[index].missing.is_some());
            if let Some(Some(key)) = title_keys.get(index) {
                if held {
                    settle(jobs, index, "exported", "Audio validated");
                } else if let Err(error) = finish_title(index, &folder, key) {
                    update(
                        jobs,
                        index,
                        if cancel.load(Ordering::Acquire) {
                            "cancelled"
                        } else {
                            "delivery_failed"
                        },
                        &error,
                    );
                }
                return;
            }
            update(
                jobs,
                index,
                "analyzing",
                "Find Key: 0% · analyzing validated master…",
            );
            let analysis = analyze_exported_master_progress(&folder, stems, cancel, |progress| {
                if let Ok(mut list) = jobs.lock() {
                    let job = &mut list[index];
                    job.key_progress = Some(progress.min(99));
                    job.message = format!(
                        "Find Key: {}% · analyzing validated master…",
                        progress.min(99)
                    );
                }
            });
            match analysis {
                Ok((result, save_error)) => {
                    let save_ok = save_error.is_none();
                    if let Ok(mut list) = jobs.lock() {
                        let job = &mut list[index];
                        job.key_progress = Some(100);
                        let state = if save_ok { "exported" } else { "key_failed" };
                        let message = if let Some(error) = save_error {
                            format!("Audio validated · key result could not be saved: {error}")
                        } else if result.candidate.is_some() {
                            "Find Key 100% · estimate requires review; final naming pending".into()
                        } else {
                            "Find Key 100% · inconclusive; final naming pending".into()
                        };
                        job.settle(state, &message);
                        job.key_analysis = Some(result.clone());
                    }
                    if save_ok && !held {
                        if let Err(error) = finish(index, &folder, &result) {
                            update(
                                jobs,
                                index,
                                if cancel.load(Ordering::Acquire) {
                                    "cancelled"
                                } else {
                                    "delivery_failed"
                                },
                                &error,
                            );
                        }
                    }
                }
                Err(error) => settle(
                    jobs,
                    index,
                    if cancel.load(Ordering::Acquire) {
                        "cancelled"
                    } else {
                        "key_failed"
                    },
                    &format!("Audio validated · {error}; final naming pending"),
                ),
            }
        },
        |index, event| match event {
            super::pipeline::Event::CancelledBeforeRender => {
                update(jobs, index, "cancelled", "Cancelled before rendering")
            }
            super::pipeline::Event::CancelledBeforeAnalysis => settle(
                jobs,
                index,
                "cancelled",
                "Audio validated · Find Key cancelled before analysis",
            ),
            super::pipeline::Event::AnalysisPanicked => settle(
                jobs,
                index,
                "key_failed",
                "Audio validated · key worker stopped on this beat; result not trusted",
            ),
        },
    )
}

#[cfg(test)]
fn analyze_exported_master(
    folder: &Path,
    stems: bool,
    cancel: &AtomicBool,
) -> Result<(crate::key::Analysis, Option<String>), String> {
    analyze_exported_master_progress(folder, stems, cancel, |_| {})
}
#[cfg(test)]
static ANALYZER_TEST_VISITS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
fn analyze_exported_master_progress(
    folder: &Path,
    stems: bool,
    cancel: &AtomicBool,
    on_progress: impl Fn(u8),
) -> Result<(crate::key::Analysis, Option<String>), String> {
    #[cfg(test)]
    if folder
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name.to_string_lossy().starts_with("onece-title-bypass-"))
    {
        ANALYZER_TEST_VISITS
            .lock()
            .unwrap()
            .push(folder.to_path_buf());
    }
    let master = folder.join(if stems {
        "master_Master.wav"
    } else {
        "master.wav"
    });
    let result = crate::key::analyze_with_progress(&master, cancel, on_progress)?;
    if cancel.load(Ordering::Acquire) {
        return Err("Key analysis cancelled before saving".into());
    }
    let error = save_key_analysis(folder, &result).err();
    Ok((result, error))
}

fn save_key_analysis(folder: &Path, result: &crate::key::Analysis) -> Result<(), String> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(folder.join("key-analysis.json"))
        .map_err(|e| e.to_string())?;
    file.write_all(&serde_json::to_vec_pretty(result).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())
}

pub(super) fn validate_mp3(path: &Path) -> Result<(), String> {
    use symphonia::core::{
        codecs::DecoderOptions, errors::Error, formats::FormatOptions, io::MediaSourceStream,
        meta::MetadataOptions, probe::Hint,
    };
    let source = fs::File::open(path).map_err(|e| format!("Missing MP3: {e}"))?;
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let mut format = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("Invalid MP3: {e}"))?
        .format;
    let track = format.default_track().ok_or("MP3 has no audio track")?;
    if track.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_MP3 {
        return Err("Expected MPEG Layer III audio".into());
    }
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| e.to_string())?;
    let mut frames = 0;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("Unreadable MP3 packet: {e}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = decoder
            .decode(&packet)
            .map_err(|e| format!("MP3 decode failed: {e}"))?;
        frames += decoded.frames();
    }
    if frames == 0 {
        return Err("MP3 has no decodable audio".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(folder: String) -> ExportJob {
        ExportJob {
            folder,
            state: "queued".into(),
            message: "Queued".into(),
            output: None,
            audio_exported: false,
            upload_ready: false,
            key_analysis: None,
            key_progress: None,
            delivery: None,
            missing: None,
        }
    }
    fn test_sources(root: &Path, count: usize, bytes: &[u8]) -> Vec<Source> {
        (0..count)
            .map(|i| {
                let folder = root.join(format!("input-{i}"));
                fs::create_dir(&folder).unwrap();
                let path = folder.join("smoke.flp");
                fs::write(&path, bytes).unwrap();
                let meta = fs::metadata(&path).unwrap();
                (path, meta.len(), meta.modified().unwrap())
            })
            .collect()
    }
    #[test]
    fn title_key_skips_analyzer_while_untagged_audio_still_uses_it() {
        let root = std::env::temp_dir().join(format!("onece-title-bypass-{}", attempt_id()));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let sources = test_sources(&root, 2, b"fixture");
        let jobs = Arc::new(Mutex::new(
            sources
                .iter()
                .map(|s| row(s.0.parent().unwrap().to_string_lossy().into_owned()))
                .collect(),
        ));
        let title_finishes = Mutex::new(Vec::new());
        let titles = [
            crate::naming::title_key("blesses 140 e @tof"),
            crate::naming::title_key("beat ab melody 140 @tof"),
        ];
        run_batch_with_titles(
            &sources,
            &jobs,
            &AtomicBool::new(false),
            false,
            &titles,
            |index, _, key| {
                title_finishes.lock().unwrap().push((index, key.clone()));
                Ok(())
            },
            |_, _, _| panic!("invalid audio must not finish analysis"),
            |index, _, _| {
                let out = root.join(format!("out-{index}"));
                fs::create_dir(&out).unwrap();
                fs::write(out.join("master.wav"), b"invalid audio").unwrap();
                Ok(out)
            },
        )
        .unwrap();
        assert_eq!(
            *title_finishes.lock().unwrap(),
            vec![(0, ("E".into(), None))]
        );
        let visits = ANALYZER_TEST_VISITS.lock().unwrap();
        assert!(
            !visits.contains(&root.join("out-0")),
            "title key must skip analyzer"
        );
        assert!(
            visits.contains(&root.join("out-1")),
            "untagged title must invoke analyzer"
        );
        let list = jobs.lock().unwrap();
        assert!(list[0].key_analysis.is_none());
        assert!(list[0].key_progress.is_none());
        assert_eq!(list[0].state, "preparing_delivery");
        assert!(!list[0].message.contains("Find Key"));
        assert_eq!(list[1].state, "key_failed");
        assert!(!root.join("out-0/key-analysis.json").exists());
    }
    #[test]
    fn batch_analysis_failure_is_isolated_and_completed_audio_remains_valid() {
        let root = std::env::temp_dir().join(format!("onece-pipeline-fixture-{}", attempt_id()));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let sources = test_sources(&root, 3, b"source bytes must not change");
        let jobs = Arc::new(Mutex::new(
            sources
                .iter()
                .map(|s| row(s.0.parent().unwrap().to_string_lossy().into_owned()))
                .collect(),
        ));
        let running = Arc::new(AtomicBool::new(true));
        let reset = BatchReset {
            running: running.clone(),
            jobs: jobs.clone(),
        };
        let samples: Vec<i16> = (0..11025 * 4)
            .map(|i| {
                let t = i as f32 / 11025.;
                ([261.63f32, 329.63, 392.]
                    .iter()
                    .map(|f| (std::f32::consts::TAU * f * t).sin())
                    .sum::<f32>()
                    * 5000.) as i16
            })
            .collect();
        let data: Vec<u8> = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(11025u32.to_le_bytes());
        wav.extend(22050u32.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(data);
        let finished = Mutex::new(Vec::new());
        run_batch_finish(
            &sources,
            &jobs,
            &AtomicBool::new(false),
            false,
            |index, folder, analysis| {
                assert!(folder.join("key-analysis.json").exists());
                assert!(analysis.candidate.is_some());
                finished.lock().unwrap().push(index);
                Ok(())
            },
            |index, _, _| {
                let output = root.join(format!("output-{index}"));
                fs::create_dir(&output).unwrap();
                // Model damage between validated render and analysis for one row.
                fs::write(
                    output.join("master.wav"),
                    if index == 1 {
                        b"damaged WAV".as_slice()
                    } else {
                        wav.as_slice()
                    },
                )
                .unwrap();
                Ok(output)
            },
        )
        .unwrap();
        assert_eq!(
            *finished.lock().unwrap(),
            vec![0, 2],
            "Only successfully analyzed and saved beats can enter automatic naming"
        );
        assert!(running.load(Ordering::Acquire));
        drop(reset);
        assert!(!running.load(Ordering::Acquire));
        let list = jobs.lock().unwrap();
        assert_eq!(
            list.iter().map(|j| j.state.as_str()).collect::<Vec<_>>(),
            vec!["exported", "key_failed", "exported"]
        );
        for (index, job) in list.iter().enumerate() {
            assert!(job.audio_exported);
            assert!(!job.upload_ready);
            assert_eq!(
                fs::read(&sources[index].0).unwrap(),
                b"source bytes must not change"
            );
            if index != 1 {
                assert_eq!(job.key_progress, Some(100));
                assert!(!job.key_analysis.as_ref().unwrap().auto_rename_allowed);
                assert!(root
                    .join(format!("output-{index}/key-analysis.json"))
                    .exists());
            } else {
                assert_ne!(job.key_progress, Some(100));
                assert!(job.key_analysis.is_none());
            }
        }
    }
    #[test]
    fn a_beat_with_missing_sounds_stays_with_the_user() {
        let root = tempfile::tempdir().unwrap();
        let sources = test_sources(root.path(), 3, b"fixture");
        let jobs: Arc<Mutex<Vec<ExportJob>>> = Arc::new(Mutex::new(
            sources
                .iter()
                .map(|s| row(s.0.parent().unwrap().to_string_lossy().into_owned()))
                .collect(),
        ));
        let finished = Mutex::new(Vec::new());
        // The key comes from the title, from the title, and from the audio.
        let titles = [
            crate::naming::title_key("blesses 140 e @tof"),
            crate::naming::title_key("whole 140 e @tof"),
            None,
        ];
        run_batch_with_titles(
            &sources,
            &jobs,
            &AtomicBool::new(false),
            false,
            &titles,
            |index, _, _| {
                finished.lock().unwrap().push(index);
                Ok(())
            },
            |_, _, _| panic!("a beat without its sounds must not be delivered"),
            |index, _, _| {
                let out = root.path().join(format!("out-{index}"));
                fs::create_dir(&out).unwrap();
                fs::write(out.join("master.wav"), b"no key in here").unwrap();
                let result = if index == 1 {
                    serde_json::json!({"incomplete": false})
                } else {
                    serde_json::json!({"incomplete": true, "missing": {"plugins": ["Demo Synth"], "samples": ["kick.wav"], "more": 0}})
                };
                fs::write(out.join(PROCESS_RESULT), result.to_string()).unwrap();
                Ok(out)
            },
        )
        .unwrap();
        assert_eq!(*finished.lock().unwrap(), [1], "only the whole beat");
        let list = jobs.lock().unwrap();
        for index in [0, 2] {
            let job = &list[index];
            assert_eq!(job.state, "incomplete");
            assert!(job.audio_exported && !job.upload_ready && job.delivery.is_none());
            let said = "FL Studio could not open Demo Synth and did not find kick.wav.";
            assert!(job.message.starts_with(said), "{}", job.message);
            assert!(job.message.ends_with(HELD), "{}", job.message);
            assert_eq!(job.missing.as_ref().unwrap().plugins, ["Demo Synth"]);
        }
        assert!(list[1].missing.is_none() && list[1].state != "incomplete");

        // A cancelled row stays cancelled, and still says what the audio does not have.
        let mut job = list[0].clone();
        job.settle("cancelled", "Audio validated · Find Key cancelled");
        assert_eq!(job.state, "cancelled");
        assert!(job.message.contains("cancelled. FL Studio could not open Demo Synth"));
    }
    #[test]
    #[ignore = "Real two-project FL/DSP overlap smoke; copies inputs and retains only temporary outputs"]
    fn real_overlapped_export_batch() {
        let source = std::env::var("ONECE_EXPORT_SMOKE_PROJECT")
            .expect("Provide explicit disposable source FLP");
        let original = fs::read(&source).unwrap();
        let root = std::env::temp_dir().join(format!("onece-overlap-real-{}", attempt_id()));
        fs::create_dir(&root).unwrap();
        let sources = test_sources(&root, 2, &original);
        let jobs = Arc::new(Mutex::new(
            sources
                .iter()
                .map(|s| row(s.0.parent().unwrap().to_string_lossy().into_owned()))
                .collect(),
        ));
        let paths: Vec<_> = ["mp3", "stems", "projects"]
            .iter()
            .map(|name| {
                let p = root.join(name);
                fs::create_dir(&p).unwrap();
                p
            })
            .collect();
        let config = ExportConfig {
            executable: "C:\\Program Files\\Image-Line\\FL Studio 2024\\FL64.exe".into(),
            mp3_folder: paths[0].to_string_lossy().into_owned(),
            stems_folder: paths[1].to_string_lossy().into_owned(),
            projects_folder: paths[2].to_string_lossy().into_owned(),
            compatibility_mode: true,
            ..Default::default()
        };
        let saw_analysis = AtomicBool::new(false);
        let saw_done = AtomicBool::new(false);
        let cancel = AtomicBool::new(false);
        let result = run_batch(&sources, &jobs, &cancel, false, |index, input, stage| {
            if index == 0 {
                return render_audio(&config, input, "wav", false, &cancel, stage);
            }
            let rendering = AtomicBool::new(true);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    while rendering.load(Ordering::Acquire) {
                        let state = jobs.lock().unwrap()[0].state.clone();
                        if state == "analyzing" {
                            saw_analysis.store(true, Ordering::Release);
                        }
                        if state == "exported" {
                            saw_done.store(true, Ordering::Release);
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                });
                struct StopObserver<'a>(&'a AtomicBool);
                impl Drop for StopObserver<'_> {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Release);
                    }
                }
                let stop = StopObserver(&rendering);
                let outcome = render_audio(&config, input, "wav", false, &cancel, stage);
                drop(stop);
                outcome
            })
        });
        println!("Overlap output retained at {}", root.display());
        println!(
            "Saw analysis during next render: {}, saw first result before second render ended: {}",
            saw_analysis.load(Ordering::Acquire),
            saw_done.load(Ordering::Acquire)
        );
        result.unwrap();
        let list = jobs.lock().unwrap();
        for (index, job) in list.iter().enumerate() {
            assert_eq!(job.state, "exported", "{}", job.message);
            assert_eq!(job.key_progress, Some(100));
            assert!(job.audio_exported);
            assert!(!job.upload_ready);
            assert!(job.key_analysis.is_some());
            assert_eq!(fs::read(&sources[index].0).unwrap(), original);
        }
        assert!(saw_analysis.load(Ordering::Acquire));
        assert!(saw_done.load(Ordering::Acquire));
        assert_eq!(fs::read(source).unwrap(), original);
    }
    #[test]
    #[ignore = "Explicit real WAV integration; writes only to a new temporary test folder"]
    fn real_exported_key_result_preserved() {
        let source =
            std::env::var("ONECE_KEY_SMOKE_WAV").expect("Provide an existing validated master WAV");
        let root = std::env::temp_dir().join(format!("onece-key-integration-{}", attempt_id()));
        fs::create_dir(&root).unwrap();
        let wav = root.join("master_Master.wav");
        fs::copy(source, &wav).unwrap();
        let before = fs::read(&wav).unwrap();
        fs::write(
            root.join("audio-validated.json"),
            b"audio-marker-must-remain-unchanged",
        )
        .unwrap();
        let (result, error) =
            analyze_exported_master(&root, true, &AtomicBool::new(false)).unwrap();
        assert!(error.is_none());
        let saved: crate::key::Analysis =
            serde_json::from_slice(&fs::read(root.join("key-analysis.json")).unwrap()).unwrap();
        assert_eq!(saved.status, result.status);
        assert_eq!(
            saved.audio_path,
            wav.canonicalize().unwrap().to_string_lossy()
        );
        assert!(!saved.auto_rename_allowed);
        assert_eq!(
            fs::read(root.join("audio-validated.json")).unwrap(),
            b"audio-marker-must-remain-unchanged"
        );
        assert_eq!(fs::read(&wav).unwrap(), before);
        assert!(analyze_exported_master(&root, true, &AtomicBool::new(true))
            .unwrap_err()
            .contains("cancelled"));
        assert!(
            save_key_analysis(&root, &result).is_err(),
            "Must never overwrite an existing result"
        );
        println!("Key integration output retained at {}", root.display());
    }
    #[test]
    fn missing_or_fake_mp3_cannot_count_as_an_export() {
        let root = std::env::temp_dir().join(format!("onece-mp3-check-{}", attempt_id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("master.mp3");
        assert!(validate_mp3(&path).is_err());
        fs::write(&path, b"this is not encoded audio").unwrap();
        assert!(validate_mp3(&path).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
