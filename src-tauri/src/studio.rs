//! Runs the bundled 1CE Studio (a local Python server), which is the whole 1CE Desktop
//! interface, and shows it in the main window. The Studio listens only on 127.0.0.1 and is
//! the only remote origin with IPC access (see capabilities/studio.json). While it starts,
//! the main window shows the bundled startup screen; when Python or the Studio files are
//! missing, that screen shows the reason and a retry button.
use serde::Serialize;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, Url};

pub const PORT: u16 = 8795;
const READY_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Default)]
pub struct StudioState(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    child: Option<Child>,
    state: &'static str,
    error: Option<String>,
    /// Studio tab to open once it is ready (URL fragment such as "timer").
    pending: Option<String>,
    token: String,
    /// The startup screen, to show it again while the app closes for an update.
    home: Option<Url>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct StudioStatus {
    state: String,
    url: String,
    error: Option<String>,
}

pub fn studio_url() -> Url {
    Url::parse(&format!("http://127.0.0.1:{PORT}/")).expect("static Studio URL")
}

fn status_of(inner: &Inner) -> StudioStatus {
    StudioStatus {
        state: if inner.state.is_empty() { "off" } else { inner.state }.into(),
        url: studio_url().to_string(),
        error: inner.error.clone(),
    }
}

fn is_studio(url: &Url) -> bool {
    url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port() == Some(PORT)
}

/// True when the main window currently shows the Studio.
pub fn showing(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.url().ok())
        .is_some_and(|u| is_studio(&u))
}

/// Starts the Studio in the background; the startup screen waits for it.
pub fn setup(app: &AppHandle) {
    start(app, true);
}

/// The Studio address, with the tab asked for while it was starting.
fn target(app: &AppHandle) -> Url {
    let mut url = studio_url();
    if let Ok(mut inner) = app.state::<StudioState>().0.lock() {
        if let Some(view) = inner.pending.take() {
            url.set_fragment(Some(&view));
        }
    }
    url
}

fn start(app: &AppHandle, navigate: bool) {
    {
        let state = app.state::<StudioState>();
        let Ok(mut inner) = state.0.lock() else { return };
        if matches!(inner.state, "starting" | "ready" | "updating") {
            return;
        }
        inner.state = "starting";
        inner.error = None;
    }
    let handle = app.clone();
    let _ = std::thread::Builder::new()
        .name("1ce-studio".into())
        .spawn(move || {
            let outcome = launch(&handle);
            let state = handle.state::<StudioState>();
            let status = {
                let Ok(mut inner) = state.0.lock() else { return };
                if inner.state == "updating" {
                    drop(inner);
                    outcome.map(end).ok();
                    return;
                }
                match outcome {
                    Ok(child) => {
                        inner.child = Some(child);
                        inner.state = "ready";
                        inner.error = None;
                    }
                    Err(error) => {
                        inner.state = "failed";
                        inner.error = Some(error);
                    }
                }
                status_of(&inner)
            };
            if status.state == "ready" && navigate {
                if let Some(main) = handle.get_webview_window("main") {
                    remember_home(&handle, main.url().ok());
                    let _ = main.navigate(target(&handle));
                }
            }
            let _ = handle.emit_to("main", "studio-status", status);
        });
}

fn launch(app: &AppHandle) -> Result<Child, String> {
    let dir = app
        .path()
        .resource_dir()
        .map_err(|e| e.to_string())?
        .join("studio");
    let server = dir.join("server.py");
    if !server.is_file() {
        return Err("The Studio files are missing from this install.".into());
    }
    let python = find_python().ok_or(
        "Python 3 was not found on this PC. Install Python 3 (python.org) and open the app again.",
    )?;
    let data = app
        .path()
        .app_local_data_dir()
        .map_err(|e| e.to_string())?
        .join("studio");
    let dados = data.join("dados");
    let midia = data.join("midia");
    std::fs::create_dir_all(&dados).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&midia).map_err(|e| e.to_string())?;
    if port_busy() {
        // A previous app session may still be closing its Studio; give it a moment.
        let until = Instant::now() + Duration::from_secs(5);
        while port_busy() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(250));
        }
        if port_busy() {
            return Err(format!(
                "Port {PORT} is already used by another program. Close the other Studio and try again."
            ));
        }
    }
    let token = new_token()?;
    let log = std::fs::File::create(data.join("studio.log")).map_err(|e| e.to_string())?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let mut command = Command::new(&python);
    command
        .args(["-I", "-B"])
        .arg(&server)
        .current_dir(&dir)
        .env("STUDIO_PORT", PORT.to_string())
        .env("STUDIO_DADOS", &dados)
        .env("STUDIO_MIDIA", &midia)
        .env("STUDIO_TOKEN", &token)
        .env("STUDIO_APP", "1")
        .env("STUDIO_AVISOS", crate::notices::folder(app)?)
        .env("STUDIO_PARENT_PID", std::process::id().to_string())
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(err));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("Could not start the Studio’s Python: {e}"))?;
    let until = Instant::now() + READY_TIMEOUT;
    loop {
        if ping(&token) {
            if let Ok(mut inner) = app.state::<StudioState>().0.lock() {
                inner.token = token;
            }
            return Ok(child);
        }
        if let Ok(Some(code)) = child.try_wait() {
            let detail = std::fs::read_to_string(data.join("studio.log")).unwrap_or_default();
            let tail: String = detail
                .lines()
                .rev()
                .take(3)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(" · ");
            return Err(format!("The Studio closed while opening ({code}). {tail}").trim().to_string());
        }
        if Instant::now() > until {
            let _ = child.kill();
            return Err("The Studio took too long to open.".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn addr() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], PORT))
}

fn port_busy() -> bool {
    TcpStream::connect_timeout(&addr(), Duration::from_millis(200)).is_ok()
}

/// Asks the Studio to prove it is ours; the token itself never travels back.
fn ping(token: &str) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr(), Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let request = format!(
        "GET /api/ping HTTP/1.0\r\nHost: 127.0.0.1:{PORT}\r\nX-Studio-Token: {token}\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut body = String::new();
    let _ = stream.take(4096).read_to_string(&mut body);
    body.starts_with("HTTP/1.0 200") && body.contains("\"app\": true")
}

fn new_token() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|_| "Could not create the Studio’s local key.")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn version_of(dir: &Path) -> u32 {
    dir.file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("Python3"))
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// pythonw.exe runs without a console window. Newest user install first, then PATH.
fn find_python() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("ONECE_STUDIO_PYTHON").map(PathBuf::from) {
        if path.is_file() {
            return Some(path);
        }
    }
    let mut roots = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Programs").join("Python"));
    }
    for key in ["ProgramFiles", "ProgramW6432"] {
        if let Some(base) = std::env::var_os(key) {
            roots.push(PathBuf::from(base));
        }
    }
    let mut found: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| std::fs::read_dir(root).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|dir| version_of(dir) >= 10 && dir.join("pythonw.exe").is_file())
        .collect();
    found.sort_by_key(|dir| std::cmp::Reverse(version_of(dir)));
    if let Some(dir) = found.first() {
        return Some(dir.join("pythonw.exe"));
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .filter(|dir| !dir.to_string_lossy().to_lowercase().contains("windowsapps"))
            .map(|dir| dir.join("pythonw.exe"))
            .find(|exe| exe.is_file())
    })
}

fn end(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Stops the Studio when the app exits.
pub fn stop(app: &AppHandle) {
    if let Some(state) = app.try_state::<StudioState>() {
        if let Ok(mut inner) = state.0.lock() {
            inner.child.take().map(end);
            inner.state = "off";
        }
    }
}

fn remember_home(app: &AppHandle, shown: Option<Url>) {
    let Some(shown) = shown.filter(|url| !is_studio(url) && url.has_host()) else {
        return;
    };
    if let Ok(mut inner) = app.state::<StudioState>().0.lock() {
        inner.home = Some(shown);
    }
}

/// Closes the Studio for an update, after it said that nothing is running. The main window goes
/// back to the startup screen, and nothing opens the Studio again until `back`.
pub(crate) fn leave(app: &AppHandle) {
    let state = app.state::<StudioState>();
    let (child, home) = {
        let mut inner = state.0.lock().unwrap_or_else(|error| error.into_inner());
        inner.state = "updating";
        inner.error = None;
        (inner.child.take(), inner.home.clone())
    };
    let home = home.or_else(|| Url::parse("http://tauri.localhost/").ok());
    if let Some((main, home)) = app.get_webview_window("main").zip(home) {
        let _ = main.navigate(home);
    }
    child.map(end);
}
/// The update did not happen: opens the Studio again.
pub(crate) fn back(app: &AppHandle) {
    let state = app.state::<StudioState>();
    state.0.lock().unwrap_or_else(|error| error.into_inner()).state = "";
    start(app, true);
}

/// Shows the main window on a Studio tab ("timer"), starting the Studio when it is not running.
pub fn open_view(app: &AppHandle, view: &str) -> Result<(), String> {
    let main = app
        .get_webview_window("main")
        .ok_or("Main window unavailable")?;
    let _ = main.show();
    let _ = main.set_focus();
    if let Ok(mut inner) = app.state::<StudioState>().0.lock() {
        inner.pending = Some(view.to_string());
    }
    if is_ready(app) {
        main.navigate(target(app)).map_err(|e| e.to_string())?;
    } else {
        start(app, true);
    }
    Ok(())
}

/// The Studio's local key while it runs, for the app's own calls to the Studio.
pub(crate) fn local_token(app: &AppHandle) -> Option<String> {
    let state = app.try_state::<StudioState>()?;
    let inner = state.0.lock().ok()?;
    (inner.state == "ready" && !inner.token.is_empty()).then(|| inner.token.clone())
}

fn is_ready(app: &AppHandle) -> bool {
    let token = match app.state::<StudioState>().0.lock() {
        Ok(inner) if inner.state == "ready" => inner.token.clone(),
        _ => return false,
    };
    if ping(&token) {
        return true;
    }
    // The Studio stopped (crash or killed); clear it so it can start again.
    if let Ok(mut inner) = app.state::<StudioState>().0.lock() {
        if inner.state == "ready" {
            inner.child.take().map(end);
            inner.state = "";
        }
    }
    false
}

#[tauri::command]
pub fn studio_status(app: AppHandle) -> Result<StudioStatus, String> {
    let inner = app.state::<StudioState>();
    let inner = inner.0.lock().map_err(|e| e.to_string())?;
    Ok(status_of(&inner))
}

/// Shows the Studio, starting it again when it is not running.
#[tauri::command]
pub async fn studio_open(app: AppHandle) -> Result<StudioStatus, String> {
    if is_ready(&app) {
        let main = app
            .get_webview_window("main")
            .ok_or("Main window unavailable")?;
        main.navigate(target(&app)).map_err(|e| e.to_string())?;
    } else {
        start(&app, true);
    }
    studio_status(app)
}
