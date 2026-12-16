//! Runs the bundled 1CE Studio (a local Python server) and shows it in the main window.
//! The Studio listens only on 127.0.0.1 and is the only remote origin with IPC access
//! (see capabilities/studio.json). When Python or the Studio files are missing, the
//! classic React screen stays in place and shows the reason.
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
    classic: Option<Url>,
    token: String,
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

/// Remembers the classic screen and starts the Studio in the background.
pub fn setup(app: &AppHandle) {
    if let Some(main) = app.get_webview_window("main") {
        if let Ok(url) = main.url() {
            if let Ok(mut inner) = app.state::<StudioState>().0.lock() {
                inner.classic = Some(url);
            }
        }
    }
    start(app, true);
}

fn start(app: &AppHandle, navigate: bool) {
    {
        let state = app.state::<StudioState>();
        let Ok(mut inner) = state.0.lock() else { return };
        if matches!(inner.state, "starting" | "ready") {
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
                    let _ = main.navigate(studio_url());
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
        return Err("Os arquivos do Studio não vieram nesta instalação.".into());
    }
    let python = find_python().ok_or(
        "Python 3 não foi encontrado neste PC. Instale o Python 3 (python.org) e abra o app de novo.",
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
                "A porta {PORT} já está em uso por outro programa. Feche o outro Studio e clique em Abrir Studio."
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
        .map_err(|e| format!("Não consegui abrir o Python do Studio: {e}"))?;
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
            return Err(format!("O Studio fechou ao abrir ({code}). {tail}").trim().to_string());
        }
        if Instant::now() > until {
            let _ = child.kill();
            return Err("O Studio demorou demais para abrir.".into());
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
    getrandom::fill(&mut bytes).map_err(|_| "Não consegui criar a chave local do Studio.")?;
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

/// Stops the Studio when the app exits.
pub fn stop(app: &AppHandle) {
    if let Some(state) = app.try_state::<StudioState>() {
        if let Ok(mut inner) = state.0.lock() {
            if let Some(mut child) = inner.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            inner.state = "off";
        }
    }
}

/// Shows the classic screen; `section` opens one of its tabs (queue, timer, review, settings).
pub fn open_classic(app: &AppHandle, section: Option<&str>) -> Result<(), String> {
    let main = app
        .get_webview_window("main")
        .ok_or("Janela principal indisponível")?;
    let mut url = app
        .state::<StudioState>()
        .0
        .lock()
        .map_err(|e| e.to_string())?
        .classic
        .clone()
        .ok_or("Tela clássica indisponível")?;
    match section {
        Some(section @ ("organize" | "timer" | "review" | "settings")) => {
            url.set_query(Some(&format!("section={section}")))
        }
        _ => url.set_query(None),
    }
    main.navigate(url).map_err(|e| e.to_string())?;
    let _ = main.show();
    let _ = main.set_focus();
    Ok(())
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
        if let Some(mut child) = inner.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        inner.state = "";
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
            .ok_or("Janela principal indisponível")?;
        main.navigate(studio_url()).map_err(|e| e.to_string())?;
    } else {
        start(&app, true);
    }
    studio_status(app)
}

#[tauri::command]
pub fn classic_open(app: AppHandle, section: Option<String>) -> Result<(), String> {
    open_classic(&app, section.as_deref())
}
