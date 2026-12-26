//! Connected apps: Claude or ChatGPT (through the 1CE MCP connector) ask this 1CE Desktop to
//! export FL Studio projects and upload them to the user's 1CE library as private beats.
//! The export is the Export tab's own engine (FL Studio opens minimized without focus in
//! Compatibility mode, or on a hidden desktop when that mode is off); nothing controls the screen.
//! The cloud sees only project names, the parent folder's name, BPM, dates and an opaque key per
//! project: paths, the Windows user name and file contents stay on this PC.
//! The 1CE sign-in belongs to the Studio (studio/sessao.py: its refresh token rotates and works
//! once), so this module asks the Studio for the current access token over 127.0.0.1.
use crate::render::{finalize::Receipt, jobs, ExportState};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

const SETTINGS_FILE: &str = "connected-apps.json";
const SALT_FILE: &str = "connected-apps-salt";
const MAX_PROJECTS: usize = 2000;
/// The cloud counts the Desktop as open for 90 s after its last call.
const HEARTBEAT: Duration = Duration::from_secs(45);
const LIST_EVERY: Duration = Duration::from_secs(120);
const RESCAN_EVERY: Duration = Duration::from_secs(15 * 60);
const ACCESS_FOR: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_secs(15);
const WATCH: Duration = Duration::from_secs(2);
const PROGRESS_EVERY: Duration = Duration::from_secs(15);
const WAITING_EVERY: Duration = Duration::from_secs(60);
const BUSY_LIMIT: Duration = Duration::from_secs(20 * 60);
const NOT_FOUND: &str = "Project not found on this computer";
const TURNED_OFF: &str = "1CE Desktop turned off exports from connected apps.";
const FL_SETUP: &str = "FL Studio is not set up in 1CE Desktop. Choose FL Studio in Settings.";

// ---------- settings ----------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Settings {
    accepts_exports: bool,
    /// Export tab choices, used when the connected app does not choose.
    format: String,
    stems: bool,
    template: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            accepts_exports: true,
            format: "both".into(),
            stems: true,
            template: crate::naming::DEFAULT_TEMPLATE.into(),
        }
    }
}

fn valid_format(format: &str) -> bool {
    matches!(format, "wav" | "mp3" | "both")
}

fn valid_template(template: &str) -> bool {
    template.contains("{key}")
        && template.chars().count() <= 200
        && !template.chars().any(char::is_control)
}

impl Settings {
    fn normalized(mut self) -> Self {
        let default = Self::default();
        if !valid_format(&self.format) {
            self.format = default.format;
        }
        if !valid_template(&self.template) {
            self.template = default.template;
        }
        self
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    state: &'static str,
    message: String,
}

#[derive(Default)]
pub(crate) struct ConnectedApps {
    shared: Mutex<Shared>,
    wake: Condvar,
}

#[derive(Default)]
struct Shared {
    settings: Option<Settings>,
    status: Option<Status>,
    changed: bool,
}

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map_err(|_| "The app data folder is unavailable.".to_string())
}

fn load_settings(app: &AppHandle) -> Settings {
    data_dir(app)
        .ok()
        .and_then(|dir| std::fs::read(dir.join(SETTINGS_FILE)).ok())
        .and_then(|bytes| serde_json::from_slice::<Settings>(&bytes).ok())
        .unwrap_or_default()
        .normalized()
}

fn write_settings(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let dir = data_dir(app)?;
    let fail = |_| "Could not save this setting.".to_string();
    std::fs::create_dir_all(&dir).map_err(fail)?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(fail)?;
    serde_json::to_writer_pretty(temp.as_file_mut(), settings)
        .map_err(|_| "Could not save this setting.".to_string())?;
    temp.persist(dir.join(SETTINGS_FILE))
        .map_err(|_| "Could not save this setting.".to_string())?;
    Ok(())
}

impl ConnectedApps {
    fn settings(&self, app: &AppHandle) -> Settings {
        match self.shared.lock() {
            Ok(mut shared) => shared
                .settings
                .get_or_insert_with(|| load_settings(app))
                .clone(),
            Err(_) => Settings::default(),
        }
    }

    fn set_status(&self, state: &'static str, message: impl Into<String>) {
        if let Ok(mut shared) = self.shared.lock() {
            shared.status = Some(Status {
                state,
                message: message.into(),
            });
        }
    }

    fn view(&self, settings: &Settings) -> View {
        let status = if settings.accepts_exports {
            self.shared
                .lock()
                .ok()
                .and_then(|shared| shared.status.clone())
                .filter(|status| status.state != "off")
                .unwrap_or_else(|| Status {
                    state: "starting",
                    message: "Connecting to 1CE…".into(),
                })
        } else {
            off_status()
        };
        View {
            accepts_exports: settings.accepts_exports,
            status,
        }
    }

    /// Sleeps until `duration` passes or a setting changes.
    fn wait(&self, duration: Duration) {
        let Ok(shared) = self.shared.lock() else {
            std::thread::sleep(duration);
            return;
        };
        let (mut shared, _) = self
            .wake
            .wait_timeout_while(shared, duration, |shared| !shared.changed)
            .unwrap_or_else(|error| error.into_inner());
        shared.changed = false;
    }
}

fn off_status() -> Status {
    Status {
        state: "off",
        message: "Off. Claude and ChatGPT can't export from this computer.".into(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct View {
    accepts_exports: bool,
    status: Status,
}

#[tauri::command]
pub(crate) fn connected_apps_settings(
    app: AppHandle,
    state: tauri::State<ConnectedApps>,
) -> View {
    let settings = state.settings(&app);
    state.view(&settings)
}

/// Saves the switch and the Export tab choices that exports for connected apps use.
#[tauri::command]
pub(crate) fn save_connected_apps_settings(
    app: AppHandle,
    state: tauri::State<ConnectedApps>,
    accepts_exports: Option<bool>,
    format: Option<String>,
    stems: Option<bool>,
    template: Option<String>,
) -> Result<View, String> {
    let old = state.settings(&app);
    let mut settings = old.clone();
    if let Some(value) = accepts_exports {
        settings.accepts_exports = value;
    }
    if let Some(value) = format {
        if !valid_format(&value) {
            return Err("Unsupported export format.".into());
        }
        settings.format = value;
    }
    if let Some(value) = stems {
        settings.stems = value;
    }
    if let Some(value) = template {
        if !valid_template(&value) {
            return Err("The naming template must include {key}.".into());
        }
        settings.template = value;
    }
    if settings != old {
        write_settings(&app, &settings)?;
        if let Ok(mut shared) = state.shared.lock() {
            shared.settings = Some(settings.clone());
            shared.changed = true;
        }
        state.wake.notify_all();
    }
    Ok(state.view(&settings))
}

// ---------- what the cloud sees ----------

/// Project from the Studio's folder scan (studio/biblioteca.py projetos_app). Local only.
#[derive(Clone, Deserialize)]
struct LocalProject {
    pasta: String,
    nome: String,
    #[serde(default)]
    pai: Option<String>,
    #[serde(default)]
    bpm: Option<f64>,
    #[serde(default)]
    modificado: Option<f64>,
    #[serde(default)]
    audio: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct CloudProject {
    key: String,
    name: String,
    folder: Option<String>,
    bpm: Option<f64>,
    modified_at: Option<String>,
    has_audio: bool,
}

#[derive(Clone)]
struct Known {
    folder: String,
    title: String,
}

/// Opaque, stable per PC: the cloud cannot turn it back into a path.
fn project_key(salt: &[u8], path: &str) -> String {
    let normal = path.replace('/', "\\");
    let normal = normal.trim_end_matches('\\').to_lowercase();
    let mut digest = Sha256::new();
    digest.update(salt);
    digest.update([0u8]);
    digest.update(normal.as_bytes());
    URL_SAFE_NO_PAD.encode(digest.finalize())
}

/// One line of text without slashes or control characters, at most `max` UTF-16 units
/// (what the cloud counts).
pub(crate) fn clean_text(value: &str, max: usize) -> String {
    let mut out = String::new();
    let mut units = 0;
    let mut space = false;
    for c in value.chars() {
        let c = if c == '/' || c == '\\' || c.is_control() || c.is_whitespace() {
            ' '
        } else {
            c
        };
        if c == ' ' {
            if out.is_empty() || space {
                continue;
            }
            space = true;
        } else {
            space = false;
        }
        if units + c.len_utf16() > max {
            break;
        }
        units += c.len_utf16();
        out.push(c);
    }
    out.trim_end().to_string()
}

fn build_projects(
    salt: &[u8],
    list: &[LocalProject],
    user: &str,
) -> (Vec<CloudProject>, HashMap<String, Known>) {
    let user = user.trim().to_lowercase();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut known = HashMap::new();
    for project in list {
        if out.len() >= MAX_PROJECTS {
            break;
        }
        let path = Path::new(&project.pasta);
        if !path.is_absolute() {
            continue;
        }
        let key = project_key(salt, &project.pasta);
        if !seen.insert(key.clone()) {
            continue;
        }
        let mut name = clean_text(&project.nome, 180);
        if name.is_empty() {
            name = "Untitled project".into();
        }
        let folder = project
            .pai
            .as_deref()
            .map(|folder| clean_text(folder, 180))
            .filter(|folder| {
                !folder.is_empty()
                    && !folder.ends_with(':')
                    && (user.is_empty() || folder.to_lowercase() != user)
            });
        let bpm = project
            .bpm
            .filter(|bpm| bpm.is_finite() && *bpm > 0.0 && *bpm < 1000.0);
        let modified_at = project
            .modificado
            .filter(|time| time.is_finite() && *time > 0.0)
            .and_then(|time| chrono::DateTime::from_timestamp(time as i64, 0))
            .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        let title = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&project.nome)
            .to_string();
        known.insert(
            key.clone(),
            Known {
                folder: project.pasta.clone(),
                title,
            },
        );
        out.push(CloudProject {
            key,
            name,
            folder,
            bpm,
            modified_at,
            has_audio: project.audio,
        });
    }
    (out, known)
}

fn list_hash(projects: &[CloudProject]) -> Vec<u8> {
    Sha256::digest(serde_json::to_vec(projects).unwrap_or_default()).to_vec()
}

/// Error text for the cloud: known causes in plain words, anything else cut before the first
/// path or link, without the Windows user name.
pub(crate) fn sanitize(message: &str, user: &str) -> String {
    const KNOWN: &[(&str, &str)] = &[
        ("Choose FL Studio in Settings", FL_SETUP),
        ("Configure FL Studio first", FL_SETUP),
        ("Select FL Studio's FL64.exe or FL.exe", FL_SETUP),
        (
            "Choose the MP3 and Projects destinations",
            "Export folders are not set up in 1CE Desktop. Choose them in Settings.",
        ),
        (
            "Selected FLP changed",
            "The project changed on this computer. Try again in a moment.",
        ),
        (
            "junctions or cloud placeholders",
            "This project is in a cloud or linked folder that 1CE Desktop cannot export from.",
        ),
        (
            "symbolic links",
            "This project is in a cloud or linked folder that 1CE Desktop cannot export from.",
        ),
        (
            "Key inconclusive",
            "The key could not be detected. Open 1CE Desktop and choose the key to finish this beat.",
        ),
        (
            "1CE authorization expired",
            "The 1CE sign-in in 1CE Desktop expired. Sign in again in Settings.",
        ),
        (
            "overlaps the source project",
            "This project is inside an export folder. Change the export folders in Settings.",
        ),
        (
            "must not be inside the source project",
            "This project is inside an export folder. Change the export folders in Settings.",
        ),
        (
            "Cannot validate FLP",
            "FL Studio could not read this project file.",
        ),
        (
            "upload limit reached",
            "1CE upload limit reached. Try again later.",
        ),
    ];
    let message = message.trim();
    if let Some((_, plain)) = KNOWN.iter().find(|(cause, _)| message.contains(cause)) {
        return (*plain).into();
    }
    let mut cut = message.len();
    for marker in [":\\", ":/"] {
        if let Some(index) = message.find(marker) {
            let start = if index > 0 && message.as_bytes()[index - 1].is_ascii_alphabetic() {
                index - 1
            } else {
                index
            };
            cut = cut.min(start);
        }
    }
    for marker in ["\\", "/", "http", "www."] {
        if let Some(index) = message.find(marker) {
            cut = cut.min(index);
        }
    }
    let mut text = message[..cut].to_string();
    let user = user.trim();
    if user.chars().count() >= 2 {
        let lower = text.to_lowercase();
        let needle = user.to_lowercase();
        if lower.len() == text.len() && needle.len() == user.len() {
            while let Some(index) = text.to_lowercase().find(&needle) {
                text.replace_range(index..index + needle.len(), "");
            }
        }
    }
    let text = clean_text(&text, 200);
    let text = text
        .trim_end_matches(|c: char| c == ' ' || c == ':' || c == '(' || c == '"' || c == '\'' || c == '-' || c == ',')
        .to_string();
    if text.chars().filter(|c| c.is_alphanumeric()).count() < 3 {
        return "1CE Desktop could not export this project.".into();
    }
    text
}

/// The same files the Export tab's Upload button sends: the named MP3 (else WAV) and the
/// stems ZIP.
fn pick_files(receipt: &Receipt) -> Option<(String, Option<String>)> {
    if !receipt.upload_ready {
        return None;
    }
    let name = receipt.final_name.to_lowercase();
    let base = |path: &PathBuf| {
        path.file_name()
            .and_then(|value| value.to_str())
            .map(str::to_lowercase)
    };
    let audio = ["mp3", "wav"].iter().find_map(|extension| {
        let wanted = format!("{name}.{extension}");
        receipt
            .destinations
            .iter()
            .find(|path| base(path).as_deref() == Some(wanted.as_str()))
    })?;
    let stems = receipt.destinations.iter().find(|path| {
        path.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
    });
    Some((
        audio.to_string_lossy().into_owned(),
        stems.map(|path| path.to_string_lossy().into_owned()),
    ))
}

pub(crate) fn uuid_shape(value: &str) -> bool {
    value.len() == 36
        && value.char_indices().all(|(index, c)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

fn key_shape(value: &str) -> bool {
    (8..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn job_id_shape(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub(crate) fn access_shape(value: &str) -> bool {
    value.strip_prefix("dsk_a_").is_some_and(|rest| {
        (20..=200).contains(&rest.len())
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

/// The 1CE API the Studio talks to: https, or http on this PC for tests.
pub(crate) fn valid_api(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    let host = url.host_str()?;
    let allowed = match url.scheme() {
        "https" => true,
        "http" => matches!(host, "127.0.0.1" | "localhost"),
        _ => false,
    };
    if !allowed
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

/// "Exported" is the short step between Find Key and delivery, not an end.
pub(crate) fn finished(state: &str) -> bool {
    !jobs::active(state) && state != "exported"
}

pub(crate) fn busy_error(message: &str) -> bool {
    message.contains("An export batch is already running")
        || message.contains("Another queue operation is running")
        || message.contains("Wait for the current export")
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct JobResult {
    key: String,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    beat_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl JobResult {
    fn uploaded(key: &str, beat_id: String) -> Self {
        Self {
            key: key.into(),
            status: "uploaded",
            beat_id: Some(beat_id),
            error: None,
        }
    }
    fn failed(key: &str, error: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            status: "failed",
            beat_id: None,
            error: Some(error.into()),
        }
    }
    fn skipped(key: &str, error: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            status: "skipped",
            beat_id: None,
            error: Some(error.into()),
        }
    }
}

/// What one exported project ends as, from its Export row and its upload.
fn row_result(
    key: &str,
    row: Option<&jobs::ExportJob>,
    upload: Option<&Result<String, String>>,
    user: &str,
) -> JobResult {
    match upload {
        Some(Ok(beat_id)) => return JobResult::uploaded(key, beat_id.clone()),
        Some(Err(error)) => return JobResult::failed(key, error.clone()),
        None => {}
    }
    match row.map(|row| (row.state.as_str(), row.message.as_str())) {
        Some(("cancelled", _)) => JobResult::skipped(key, "Cancelled"),
        Some(("delivered", _)) => JobResult::skipped(key, "Cancelled before upload"),
        Some(("failed" | "delivery_failed" | "key_failed", message)) => {
            JobResult::failed(key, sanitize(message, user))
        }
        _ => JobResult::failed(key, "Export did not finish"),
    }
}

// ---------- 1CE ----------

#[derive(Debug, PartialEq)]
enum CloudError {
    Expired,
    AgentRequired,
    NotFound,
    Forbidden,
    RateLimited(u64),
    Network,
    Http(u16),
}

/// The desktop routes of the 1CE API: Bearer only, never a cookie or an Origin.
struct Cloud {
    client: Client,
    api: String,
}

impl Cloud {
    fn new(api: &str) -> Result<Self, String> {
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .user_agent(concat!("1ce-desktop/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| "Could not initialize the 1CE connection.".to_string())?;
        Ok(Self {
            client,
            api: api.trim_end_matches('/').into(),
        })
    }

    async fn send(
        &self,
        method: Method,
        route: &str,
        token: &str,
        body: Option<&Value>,
    ) -> Result<Value, CloudError> {
        let mut request = self
            .client
            .request(method, format!("{}{route}", self.api))
            .bearer_auth(token)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(|_| CloudError::Network)?;
        let status = response.status();
        if status.is_success() {
            let bytes = response.bytes().await.map_err(|_| CloudError::Network)?;
            if bytes.is_empty() {
                return Ok(json!({}));
            }
            return serde_json::from_slice(&bytes).map_err(|_| CloudError::Http(status.as_u16()));
        }
        match status {
            StatusCode::UNAUTHORIZED => Err(CloudError::Expired),
            StatusCode::FORBIDDEN => Err(CloudError::Forbidden),
            StatusCode::NOT_FOUND => Err(CloudError::NotFound),
            StatusCode::TOO_MANY_REQUESTS => Err(CloudError::RateLimited(
                response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.trim().parse::<u64>().ok())
                    .unwrap_or(60)
                    .clamp(1, 300),
            )),
            StatusCode::CONFLICT => {
                let body: Value = response.json().await.unwrap_or_default();
                if body.get("code").and_then(Value::as_str) == Some("desktop_agent_required") {
                    Err(CloudError::AgentRequired)
                } else {
                    Err(CloudError::Http(409))
                }
            }
            other => Err(CloudError::Http(other.as_u16())),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    id: String,
    #[serde(default)]
    app_name: Option<String>,
    #[serde(default)]
    projects: Vec<JobProject>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    stems: Option<bool>,
    #[serde(default)]
    cancel_requested: bool,
    #[serde(default)]
    resumed: bool,
}

#[derive(Deserialize)]
struct JobProject {
    key: String,
}

// ---------- the worker ----------

/// Keeps this PC "open" for 1CE while a job runs: 1CE counts only PUT agent and jobs/next as
/// signs of life, and a render or a large upload takes longer than its 90 s window.
struct KeepAlive {
    stop: Arc<(Mutex<bool>, Condvar)>,
}

impl KeepAlive {
    fn start(app: &AppHandle, cloud: &Cloud, token: Arc<Mutex<String>>) -> Self {
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let flag = stop.clone();
        let app = app.clone();
        let cloud = Cloud {
            client: cloud.client.clone(),
            api: cloud.api.clone(),
        };
        let _ = std::thread::Builder::new()
            .name("1ce-connected-apps-alive".into())
            .spawn(move || {
                let body = json!({"acceptsExports": true, "appVersion": env!("CARGO_PKG_VERSION")});
                loop {
                    let (lock, wake) = &*flag;
                    let Ok(guard) = lock.lock() else { return };
                    let (guard, _) = wake
                        .wait_timeout_while(guard, HEARTBEAT, |stopped| !*stopped)
                        .unwrap_or_else(|error| error.into_inner());
                    if *guard {
                        return;
                    }
                    drop(guard);
                    // Turned off: the worker reports that itself; never say "on" over it.
                    if !app.state::<ConnectedApps>().settings(&app).accepts_exports {
                        continue;
                    }
                    let token = token.lock().map(|t| t.clone()).unwrap_or_default();
                    if !token.is_empty() {
                        // A refused token is renewed by the worker on its next call.
                        let _ = tauri::async_runtime::block_on(cloud.send(
                            Method::PUT,
                            "/api/desktop/agent",
                            &token,
                            Some(&body),
                        ));
                    }
                }
            });
        Self { stop }
    }
}

impl Drop for KeepAlive {
    fn drop(&mut self) {
        let (lock, wake) = &*self.stop;
        if let Ok(mut stopped) = lock.lock() {
            *stopped = true;
        }
        wake.notify_all();
    }
}

enum Fail {
    Starting,
    SignedOut,
    Offline,
    Wait(u64),
    Studio(String),
    Cloud(CloudError),
}

struct Access {
    token: String,
    account: String,
    api: String,
    at: Instant,
}

struct Agent {
    app: AppHandle,
    local: Client,
    cloud: Option<Cloud>,
    access: Option<Access>,
    /// The current access token, for the KeepAlive thread.
    live_token: Arc<Mutex<String>>,
    salt: Vec<u8>,
    user: String,
    known: HashMap<String, Known>,
    projects: Vec<CloudProject>,
    listed: Option<Instant>,
    rescanned: Option<Instant>,
    /// Account and switch of the last PUT that carried the project list, and that list.
    sent_for: Option<(String, bool)>,
    sent_hash: Option<Vec<u8>>,
    last_put: Option<Instant>,
    poll: Duration,
    /// A finish report that did not reach 1CE yet: job ID and body.
    pending: Option<(String, Value)>,
}

fn due(last: Option<Instant>, every: Duration) -> bool {
    last.is_none_or(|at| at.elapsed() >= every)
}

fn salt(app: &AppHandle) -> Result<Vec<u8>, String> {
    let path = data_dir(app)?.join(SALT_FILE);
    let parse = |text: &str| -> Option<Vec<u8>> {
        let text = text.trim();
        (text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())).then(|| {
            (0..32)
                .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap_or(0))
                .collect()
        })
    };
    if let Some(salt) = std::fs::read_to_string(&path).ok().as_deref().and_then(parse) {
        return Ok(salt);
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Could not create the project keys.".to_string())?;
    let text: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::create_dir_all(path.parent().ok_or("Invalid app data folder.")?)
        .map_err(|_| "Could not save the project keys.".to_string())?;
    use std::io::Write;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut file) => {
            file.write_all(text.as_bytes())
                .map_err(|_| "Could not save the project keys.".to_string())?;
            Ok(bytes.to_vec())
        }
        // Another start wrote it first, or an unreadable file sits there.
        Err(_) => std::fs::read_to_string(&path)
            .ok()
            .as_deref()
            .and_then(parse)
            .ok_or_else(|| "Could not read the project keys.".to_string()),
    }
}

/// Starts the worker that keeps this PC visible to connected apps and runs their exports.
pub fn start(app: &AppHandle) {
    let handle = app.clone();
    let _ = std::thread::Builder::new()
        .name("1ce-connected-apps".into())
        .spawn(move || {
            let state = handle.state::<ConnectedApps>();
            let salt = loop {
                match salt(&handle) {
                    Ok(salt) => break salt,
                    Err(error) => {
                        state.set_status("error", error);
                        state.wait(Duration::from_secs(60));
                    }
                }
            };
            let Ok(local) = Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(3))
                .build()
            else {
                state.set_status("error", "Could not start the connection to the Studio.");
                return;
            };
            let mut agent = Agent {
                app: handle.clone(),
                local,
                cloud: None,
                access: None,
                live_token: Arc::default(),
                salt,
                user: std::env::var("USERNAME").unwrap_or_default(),
                known: HashMap::new(),
                projects: Vec::new(),
                listed: None,
                rescanned: None,
                sent_for: None,
                sent_hash: None,
                last_put: None,
                poll: Duration::from_secs(5),
                pending: None,
            };
            loop {
                let wait = agent.tick();
                state.wait(wait);
            }
        });
}

impl Agent {
    fn state(&self) -> tauri::State<'_, ConnectedApps> {
        self.app.state::<ConnectedApps>()
    }

    fn status(&self, state: &'static str, message: impl Into<String>) {
        self.state().set_status(state, message);
    }

    fn accepts(&self) -> bool {
        self.state().settings(&self.app).accepts_exports
    }

    fn studio(&self, route: &str, old: Option<&str>, timeout: Duration) -> Result<Value, Fail> {
        let token = crate::studio::local_token(&self.app).ok_or(Fail::Starting)?;
        tauri::async_runtime::block_on(async {
            let mut request = self
                .local
                .get(format!("http://127.0.0.1:{}{route}", crate::studio::PORT))
                .header("X-Studio-Token", token)
                .timeout(timeout);
            if let Some(old) = old {
                request = request.header("X-Studio-Antigo", old);
            }
            let response = request.send().await.map_err(|_| Fail::Starting)?;
            let status = response.status().as_u16();
            let body: Value = response.json().await.unwrap_or_default();
            match status {
                200 => Ok(body),
                401 | 409 => Err(Fail::SignedOut),
                429 => Err(Fail::Wait(60)),
                503 => Err(Fail::Offline),
                _ if route.starts_with("/api/app/acesso") => Err(Fail::Studio(
                    "1CE Desktop could not check your 1CE sign-in. Trying again…".into(),
                )),
                _ => Err(Fail::Studio(
                    "1CE Desktop could not read your projects. Trying again…".into(),
                )),
            }
        })
    }

    /// The access token of the Studio's 1CE sign-in; `old` asks for a new one because 1CE
    /// refused it.
    fn ensure_access(&mut self, old: Option<String>) -> Result<(), Fail> {
        if old.is_none() && self.access.as_ref().is_some_and(|a| a.at.elapsed() < ACCESS_FOR) {
            return Ok(());
        }
        let reply = match self.studio("/api/app/acesso", old.as_deref(), Duration::from_secs(40)) {
            Ok(reply) => reply,
            Err(fail) => {
                if matches!(fail, Fail::SignedOut) {
                    self.access = None;
                    self.sent_for = None;
                }
                return Err(fail);
            }
        };
        let token = reply
            .get("token")
            .and_then(Value::as_str)
            .filter(|token| access_shape(token))
            .ok_or_else(|| Fail::Studio("The Studio returned an invalid 1CE sign-in.".into()))?;
        let api = reply
            .get("api")
            .and_then(Value::as_str)
            .and_then(valid_api)
            .ok_or_else(|| Fail::Studio("The Studio uses an invalid 1CE address.".into()))?;
        let account: String = reply
            .get("conta")
            .and_then(Value::as_str)
            .unwrap_or("sessao")
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(32)
            .collect();
        let same = self
            .access
            .as_ref()
            .is_some_and(|a| a.account == account && a.api == api);
        if !same {
            self.sent_for = None;
            self.pending = None;
            self.cloud = None;
        }
        if self.cloud.is_none() {
            self.cloud = Some(Cloud::new(&api).map_err(Fail::Studio)?);
        }
        if let Ok(mut live) = self.live_token.lock() {
            *live = token.to_string();
        }
        self.access = Some(Access {
            token: token.to_string(),
            account,
            api,
            at: Instant::now(),
        });
        Ok(())
    }

    fn send_once(&self, method: Method, route: &str, body: Option<&Value>) -> Result<Value, CloudError> {
        let (Some(cloud), Some(access)) = (self.cloud.as_ref(), self.access.as_ref()) else {
            return Err(CloudError::Expired);
        };
        tauri::async_runtime::block_on(cloud.send(method, route, &access.token, body))
    }

    /// One 1CE call; a refused token is renewed once (a 401 means 1CE did nothing).
    fn call(&mut self, method: Method, route: &str, body: Option<Value>) -> Result<Value, Fail> {
        self.ensure_access(None)?;
        match self.send_once(method.clone(), route, body.as_ref()) {
            Err(CloudError::Expired) => {
                let old = self.access.as_ref().map(|a| a.token.clone());
                self.ensure_access(old)?;
                self.send_once(method, route, body.as_ref()).map_err(Fail::Cloud)
            }
            other => other.map_err(Fail::Cloud),
        }
    }

    fn put(&mut self, accepts: bool, projects: Option<Vec<CloudProject>>) -> Result<(), Fail> {
        let mut body = json!({
            "acceptsExports": accepts,
            "appVersion": env!("CARGO_PKG_VERSION"),
        });
        if let Some(projects) = projects {
            body["projects"] = json!(projects);
        }
        let reply = self.call(Method::PUT, "/api/desktop/agent", Some(body))?;
        self.last_put = Some(Instant::now());
        self.note_poll(&reply);
        Ok(())
    }

    fn note_poll(&mut self, reply: &Value) {
        if let Some(seconds) = reply.get("pollAfterSeconds").and_then(Value::as_u64) {
            self.poll = Duration::from_secs(seconds.clamp(2, 60));
        }
    }

    fn refresh_list(&mut self, rescan: bool) -> Result<(), Fail> {
        let route = if rescan {
            "/api/app/projetos?rescan=1"
        } else {
            "/api/app/projetos"
        };
        let reply = self.studio(route, None, Duration::from_secs(300))?;
        let list: Vec<LocalProject> = reply
            .get("projetos")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok())
            .ok_or_else(|| Fail::Studio("1CE Desktop could not read your projects. Trying again…".into()))?;
        let (projects, known) = build_projects(&self.salt, &list, &self.user);
        self.projects = projects;
        self.known = known;
        self.listed = Some(Instant::now());
        if rescan {
            self.rescanned = self.listed;
        }
        Ok(())
    }

    fn busy(&self) -> bool {
        self.app.state::<ExportState>().snapshot().1 || crate::audio_queue::busy()
    }

    fn fail(&mut self, fail: Fail) -> Duration {
        match fail {
            Fail::Starting => {
                self.status("starting", "Waiting for 1CE Desktop to finish opening…");
                Duration::from_secs(5)
            }
            Fail::SignedOut | Fail::Cloud(CloudError::Expired) => {
                self.access = None;
                self.sent_for = None;
                self.status(
                    "signed_out",
                    "Sign in with 1CE in Settings so Claude or ChatGPT can reach this computer.",
                );
                RETRY
            }
            Fail::Offline | Fail::Cloud(CloudError::Network) => {
                self.status("offline", "Can't reach 1CE right now. Trying again…");
                RETRY
            }
            Fail::Wait(seconds) | Fail::Cloud(CloudError::RateLimited(seconds)) => {
                self.status("offline", "1CE asked to slow down. Trying again in a minute.");
                Duration::from_secs(seconds.clamp(5, 300))
            }
            Fail::Cloud(CloudError::Forbidden) => {
                self.status(
                    "error",
                    "1CE did not let this computer take exports. Sign in again in Settings.",
                );
                Duration::from_secs(60)
            }
            Fail::Cloud(CloudError::AgentRequired) => {
                self.sent_for = None;
                Duration::from_secs(1)
            }
            Fail::Cloud(CloudError::NotFound | CloudError::Http(_)) => {
                self.status("error", "1CE answered with an error. Trying again…");
                Duration::from_secs(30)
            }
            Fail::Studio(message) => {
                self.status("error", message);
                RETRY
            }
        }
    }

    /// One round: report this PC to 1CE and take the next export. Returns how long to wait.
    fn tick(&mut self) -> Duration {
        let settings = self.state().settings(&self.app);
        if crate::studio::local_token(&self.app).is_none() {
            return self.fail(Fail::Starting);
        }
        if let Err(fail) = self.ensure_access(None) {
            return self.fail(fail);
        }
        let account = self
            .access
            .as_ref()
            .map(|a| a.account.clone())
            .unwrap_or_default();
        if let Some((id, body)) = self.pending.clone() {
            match self.call(Method::POST, &format!("/api/desktop/jobs/{id}/finish"), Some(body)) {
                Ok(_)
                | Err(Fail::Cloud(CloudError::NotFound))
                | Err(Fail::Cloud(CloudError::Http(400))) => self.pending = None,
                Err(fail) => return self.fail(fail),
            }
        }
        if !settings.accepts_exports {
            // Off: 1CE keeps seeing this PC (so Claude hears that exports are off), without
            // the project list.
            let full = self.sent_for.as_ref() != Some(&(account.clone(), false));
            if full || due(self.last_put, HEARTBEAT) {
                if let Err(fail) = self.put(false, full.then(Vec::new)) {
                    return self.fail(fail);
                }
                if full {
                    self.sent_for = Some((account, false));
                    self.sent_hash = None;
                }
            }
            self.status("off", off_status().message);
            return HEARTBEAT;
        }
        let rescan = due(self.rescanned, RESCAN_EVERY);
        if rescan || due(self.listed, LIST_EVERY) {
            if let Err(fail) = self.refresh_list(rescan) {
                if self.listed.is_none() {
                    // Stay visible while the list is not ready, but take no export without it.
                    if due(self.last_put, HEARTBEAT) {
                        let _ = self.put(true, None);
                    }
                    return self.fail(fail);
                }
            }
        }
        let hash = list_hash(&self.projects);
        let full = self.sent_for.as_ref() != Some(&(account.clone(), true))
            || self.sent_hash.as_ref() != Some(&hash);
        let busy = self.busy();
        if full || (busy && due(self.last_put, HEARTBEAT)) {
            let projects = full.then(|| self.projects.clone());
            if let Err(fail) = self.put(true, projects) {
                return self.fail(fail);
            }
            if full {
                self.sent_for = Some((account, true));
                self.sent_hash = Some(hash);
            }
        }
        if busy {
            self.status(
                "busy",
                "Online. Exports for Claude or ChatGPT wait until your current export ends.",
            );
            return Duration::from_secs(10);
        }
        match self.call(Method::POST, "/api/desktop/jobs/next", Some(json!({}))) {
            Ok(reply) => {
                self.note_poll(&reply);
                let job = reply
                    .get("job")
                    .filter(|job| !job.is_null())
                    .cloned()
                    .and_then(|job| serde_json::from_value::<Job>(job).ok());
                match job {
                    Some(job) if job_id_shape(&job.id) => {
                        self.run_job(job, &settings);
                        // Exported projects moved to Projects: their keys change.
                        self.rescanned = None;
                        Duration::from_secs(1)
                    }
                    _ => {
                        self.status(
                            "ready",
                            "Ready. Claude or ChatGPT can ask this computer to export.",
                        );
                        self.poll
                    }
                }
            }
            Err(fail) => self.fail(fail),
        }
    }

    fn progress(
        &mut self,
        id: &str,
        stage: &str,
        message: &str,
        done: usize,
        total: usize,
    ) -> Result<bool, Fail> {
        let body = json!({
            "stage": clean_text(stage, 40),
            "message": clean_text(message, 200),
            "done": done.min(100_000),
            "total": total.min(100_000),
        });
        let reply = self.call(Method::POST, &format!("/api/desktop/jobs/{id}/progress"), Some(body))?;
        Ok(reply
            .get("cancelRequested")
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    fn finish(&mut self, id: &str, status: &str, results: Vec<JobResult>, error: Option<String>) {
        let route = format!("/api/desktop/jobs/{id}/finish");
        let mut body = json!({ "status": status, "results": results });
        if let Some(error) = error {
            body["error"] = json!(clean_text(&error, 300));
        }
        for _ in 0..3 {
            match self.call(Method::POST, &route, Some(body.clone())) {
                Ok(_) | Err(Fail::Cloud(CloudError::NotFound)) => return,
                Err(Fail::Cloud(CloudError::Http(400))) => {
                    // Never leave the job hanging: report it without the per-project details.
                    let _ = self.call(
                        Method::POST,
                        &route,
                        Some(json!({
                            "status": "failed",
                            "results": [],
                            "error": "1CE Desktop could not report the results of this export.",
                        })),
                    );
                    return;
                }
                Err(Fail::Cloud(CloudError::RateLimited(seconds)) | Fail::Wait(seconds)) => {
                    std::thread::sleep(Duration::from_secs(seconds.min(60)));
                }
                Err(_) => std::thread::sleep(Duration::from_secs(5)),
            }
        }
        self.pending = Some((id.to_string(), body));
    }

    fn upload(&mut self, receipt: &Receipt) -> Result<String, String> {
        let (audio, stems) =
            pick_files(receipt).ok_or("The exported audio file was not found.".to_string())?;
        let title = clean_text(&receipt.final_name, 180);
        for attempt in 0..2 {
            let old = (attempt > 0)
                .then(|| self.access.as_ref().map(|a| a.token.clone()))
                .flatten();
            if self.ensure_access(old).is_err() {
                return Err(
                    "The 1CE sign-in in 1CE Desktop is not available. Sign in again in Settings."
                        .into(),
                );
            }
            let Some(access) = self.access.as_ref() else {
                break;
            };
            let (api, token, account) = (access.api.clone(), access.token.clone(), access.account.clone());
            let result = tauri::async_runtime::block_on(
                crate::desktop_upload::upload_beat_with_access(
                    &self.app,
                    &api,
                    &token,
                    &account,
                    &title,
                    &audio,
                    stems.as_deref(),
                ),
            );
            match result {
                Err(error) if attempt == 0 && error.starts_with("1CE authorization expired") => {}
                Err(error) => return Err(sanitize(&error, &self.user)),
                Ok(id) if uuid_shape(&id) => return Ok(id),
                Ok(_) => return Err("1CE returned an unexpected beat ID.".into()),
            }
        }
        Err("The 1CE sign-in in 1CE Desktop expired. Sign in again in Settings.".into())
    }

    fn run_job(&mut self, job: Job, settings: &Settings) {
        let id = job.id.clone();
        let who = match job.app_name.as_deref().map(|name| clean_text(name, 40)) {
            Some(name) if !name.is_empty() => name,
            _ => "a connected app".to_string(),
        };
        let mut seen = HashSet::new();
        let keys: Vec<String> = job
            .projects
            .iter()
            .map(|project| project.key.clone())
            .filter(|key| key_shape(key) && seen.insert(key.clone()))
            .collect();
        let total = keys.len();
        if job.resumed {
            // An export cannot continue after the app restarts; its files stay where they were.
            self.finish(
                &id,
                "failed",
                Vec::new(),
                Some("1CE Desktop restarted before this export finished.".into()),
            );
            return;
        }
        let cancel_all = |keys: &[String]| -> Vec<JobResult> {
            keys.iter().map(|key| JobResult::skipped(key, "Cancelled")).collect()
        };
        if job.cancel_requested {
            self.finish(&id, "cancelled", cancel_all(&keys), None);
            return;
        }
        let _alive = self
            .cloud
            .as_ref()
            .map(|cloud| KeepAlive::start(&self.app, cloud, self.live_token.clone()));
        self.status("working", format!("Preparing an export for {who}…"));
        match self.progress(&id, "preparing", "Finding the projects on this computer", 0, total) {
            Ok(true) => {
                self.finish(&id, "cancelled", cancel_all(&keys), None);
                return;
            }
            Err(Fail::Cloud(CloudError::NotFound)) => return,
            _ => {}
        }
        if keys.iter().any(|key| !self.known.contains_key(key)) {
            let _ = self.refresh_list(true);
        }
        let format = job
            .format
            .filter(|format| valid_format(format))
            .unwrap_or_else(|| settings.format.clone());
        let stems = job.stems.unwrap_or(settings.stems);
        let mut results: Vec<Option<JobResult>> = vec![None; total];
        // (index in keys, folder, FLP file name, title)
        let mut inputs: Vec<(usize, String, String, String)> = Vec::new();
        for (index, key) in keys.iter().enumerate() {
            let Some(known) = self.known.get(key).cloned() else {
                results[index] = Some(JobResult::skipped(key, NOT_FOUND));
                continue;
            };
            let scan = crate::scanner::inspect_folder(
                Path::new(&known.folder),
                crate::naming::DEFAULT_TEMPLATE,
            );
            let Some(file) = scan.project_file else {
                results[index] = Some(JobResult::skipped(key, NOT_FOUND));
                continue;
            };
            match crate::render::preview_export_plan(
                self.app.clone(),
                known.folder.clone(),
                file.clone(),
                format.clone(),
                stems,
            ) {
                Ok(_) => inputs.push((index, known.folder, file, known.title)),
                Err(error) => {
                    results[index] = Some(JobResult::failed(key, sanitize(&error, &self.user)))
                }
            }
        }
        let collect = |results: Vec<Option<JobResult>>, keys: &[String]| -> Vec<JobResult> {
            results
                .into_iter()
                .zip(keys)
                .map(|(result, key)| result.unwrap_or_else(|| JobResult::failed(key, "Export did not finish")))
                .collect()
        };
        if inputs.is_empty() {
            let error = results
                .iter()
                .flatten()
                .find(|result| result.status == "failed")
                .and_then(|result| result.error.clone())
                .unwrap_or_else(|| "None of these projects were found on this computer.".into());
            self.finish(&id, "failed", collect(results, &keys), Some(error));
            return;
        }

        // Start the Export tab's engine, after any export the user is running.
        let app = self.app.clone();
        let export = app.state::<ExportState>();
        let waiting_since = Instant::now();
        let mut waiting_sent: Option<Instant> = None;
        loop {
            let list = inputs
                .iter()
                .map(|(_, folder, file, title)| {
                    jobs::ExportInput::new(folder.clone(), file.clone(), title.clone())
                })
                .collect();
            match jobs::start_export(
                app.clone(),
                app.state::<ExportState>(),
                list,
                format.clone(),
                stems,
                settings.template.clone(),
            ) {
                Ok(()) => break,
                Err(error) if busy_error(&error) => {
                    if waiting_since.elapsed() > BUSY_LIMIT {
                        self.finish(
                            &id,
                            "failed",
                            collect(results, &keys),
                            Some("1CE Desktop was busy with another export for too long. Try again later.".into()),
                        );
                        return;
                    }
                    if !self.accepts() {
                        self.finish(&id, "cancelled", cancel_all(&keys), Some(TURNED_OFF.into()));
                        return;
                    }
                    self.status(
                        "busy",
                        format!("Waiting for your export to end before exporting for {who}."),
                    );
                    if due(waiting_sent, WAITING_EVERY) {
                        waiting_sent = Some(Instant::now());
                        match self.progress(
                            &id,
                            "waiting",
                            "Waiting for another export on this computer to end",
                            0,
                            total,
                        ) {
                            Ok(true) => {
                                self.finish(&id, "cancelled", cancel_all(&keys), None);
                                return;
                            }
                            Err(Fail::Cloud(CloudError::NotFound)) => return,
                            _ => {}
                        }
                    }
                    std::thread::sleep(Duration::from_secs(5));
                }
                Err(error) => {
                    let message = sanitize(&error, &self.user);
                    for (index, ..) in &inputs {
                        results[*index] = Some(JobResult::failed(&keys[*index], message.clone()));
                    }
                    self.finish(&id, "failed", collect(results, &keys), Some(message));
                    return;
                }
            }
        }

        // Follow the rows, upload each delivered beat, report progress, honor a cancel.
        let before = results.iter().filter(|result| result.is_some()).count();
        let mut uploads: HashMap<usize, Result<String, String>> = HashMap::new();
        let mut cancelled: Option<Option<&'static str>> = None;
        let mut sent: Option<(String, Instant)> = None;
        let rows = loop {
            std::thread::sleep(WATCH);
            let (rows, running) = export.snapshot();
            let row_of = |folder: &str| rows.iter().find(|row| jobs::same_folder(&row.folder, folder));
            if cancelled.is_none() {
                for (n, (_, folder, ..)) in inputs.iter().enumerate() {
                    if uploads.contains_key(&n) {
                        continue;
                    }
                    let Some(receipt) = row_of(folder)
                        .filter(|row| row.state == "delivered")
                        .and_then(|row| row.delivery.clone())
                    else {
                        continue;
                    };
                    let done = before + uploads.len();
                    self.status("working", format!("Uploading for {who}: {}", receipt.final_name));
                    let _ = self.progress(
                        &id,
                        "uploading",
                        &format!("Uploading {}", receipt.final_name),
                        done,
                        total,
                    );
                    let result = self.upload(&receipt);
                    uploads.insert(n, result);
                }
            }
            let mut done = before;
            let mut current = None;
            for (n, (_, folder, _, title)) in inputs.iter().enumerate() {
                match row_of(folder) {
                    Some(row) if finished(&row.state) => {
                        if row.state != "delivered" || uploads.contains_key(&n) || cancelled.is_some() {
                            done += 1;
                        }
                    }
                    Some(_) if current.is_none() => current = Some(title.clone()),
                    _ => {}
                }
            }
            let all_done = inputs
                .iter()
                .all(|(_, folder, ..)| row_of(folder).is_none_or(|row| finished(&row.state)));
            if (all_done && done >= before + inputs.len()) || !running && all_done {
                break rows;
            }
            if !running {
                // The worker stopped with rows still open; they end as "did not finish".
                break rows;
            }
            let (stage, message) = match &current {
                Some(title) => (
                    "exporting",
                    format!("Exporting {} of {total} · {title}", (done + 1).min(total)),
                ),
                None => ("finishing", "Finishing".to_string()),
            };
            if cancelled.is_none() {
                self.status("working", format!("Exporting for {who}: {} of {total}", (done + 1).min(total)));
            }
            let signature = format!("{stage}|{done}|{message}");
            let repeat = sent
                .as_ref()
                .is_none_or(|(last, at)| *last != signature || at.elapsed() >= PROGRESS_EVERY);
            if repeat {
                sent = Some((signature, Instant::now()));
                match self.progress(&id, stage, &message, done, total) {
                    Ok(true) if cancelled.is_none() => {
                        export.request_cancel();
                        cancelled = Some(None);
                    }
                    Err(Fail::Cloud(CloudError::NotFound)) => {
                        // 1CE ended this job (it expired); stop the export and report nothing.
                        export.request_cancel();
                        return;
                    }
                    _ => {}
                }
            }
            if cancelled.is_none() && !self.accepts() {
                export.request_cancel();
                cancelled = Some(Some(TURNED_OFF));
            }
        };

        let row_of = |folder: &str| rows.iter().find(|row| jobs::same_folder(&row.folder, folder));
        for (n, (index, folder, ..)) in inputs.iter().enumerate() {
            results[*index] = Some(row_result(&keys[*index], row_of(folder), uploads.get(&n), &self.user));
        }
        let results = collect(results, &keys);
        let uploaded = results.iter().any(|result| result.status == "uploaded");
        let (status, error) = match cancelled {
            Some(reason) => ("cancelled", reason.map(str::to_string)),
            None if uploaded => ("done", None),
            None => (
                "failed",
                Some(
                    results
                        .iter()
                        .find(|result| result.status == "failed")
                        .and_then(|result| result.error.clone())
                        .unwrap_or_else(|| "No beat was uploaded.".into()),
                ),
            ),
        };
        self.finish(&id, status, results, error);
    }
}

#[cfg(test)]
#[path = "connected_apps_tests.rs"]
mod tests;
