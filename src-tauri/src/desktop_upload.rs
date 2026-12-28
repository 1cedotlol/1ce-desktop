use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::{Client, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener},
    path::Path,
    time::{Duration, Instant},
};
use tauri::{Manager, State};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    sync::Mutex,
};
use tokio_util::io::ReaderStream;

const API: &str = "https://1ce-v2-production.up.railway.app";
const CONSENT: &str = "https://1ce.lol/app/desktop-upload";
const FILES: &str = "/api/library/files";

#[derive(Default)]
pub(crate) struct UploadState(Mutex<Option<Session>>);

struct Session {
    token: String,
    account: u64,
    expires: Instant,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenResponse {
    access_token: String,
    expires_in: u64,
    account_id: Id,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Id {
    Number(u64),
    Text(String),
}

impl Id {
    fn number(&self) -> Result<u64, String> {
        let value = match self {
            Self::Number(value) => Some(*value),
            Self::Text(value) if value.bytes().all(|b| b.is_ascii_digit()) => value.parse().ok(),
            Self::Text(_) => None,
        };
        value
            .filter(|value| (1..=9_007_199_254_740_991).contains(value))
            .ok_or_else(|| "Invalid ID returned by 1CE V2.".into())
    }
}

pub(crate) fn client() -> Result<Client, String> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|_| "Could not initialize the 1CE connection.".into())
}

pub(crate) fn random_parameter() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Unable to create secure authorization state.")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn token_shape(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

fn callback_code(request: &str, port: u16, expected_state: &str) -> Option<String> {
    let mut lines = request.split("\r\n");
    let mut first = lines.next()?.split_ascii_whitespace();
    if first.next()? != "GET" {
        return None;
    }
    let target = first.next()?;
    if !target.starts_with("/callback?") || first.next()? != "HTTP/1.1" || first.next().is_some() {
        return None;
    }
    let authority = format!("127.0.0.1:{port}");
    let mut hosts = lines
        .take_while(|line| !line.is_empty())
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("host").then_some(value.trim())
        });
    if hosts.next()? != authority || hosts.next().is_some() {
        return None;
    }
    let url = Url::parse(&format!("http://{authority}{target}")).ok()?;
    if url.path() != "/callback" || url.fragment().is_some() {
        return None;
    }
    let mut code = None;
    let mut state = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "code" if code.is_none() && token_shape(&value) => code = Some(value.into_owned()),
            "state" if state.is_none() && value == expected_state => state = Some(()),
            _ => return None,
        }
    }
    state.and(code)
}

fn await_callback(listener: TcpListener, port: u16, state: String) -> Result<String, String> {
    listener
        .set_nonblocking(true)
        .map_err(|_| "Unable to monitor browser authorization.")?;
    let expires = Instant::now() + Duration::from_secs(120);
    while Instant::now() < expires {
        let (mut stream, _) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(60));
                continue;
            }
            Err(_) => return Err("Browser authorization could not be received.".into()),
        };
        let timeout = Some(Duration::from_millis(300));
        let _ = stream.set_read_timeout(timeout);
        let _ = stream.set_write_timeout(timeout);
        let mut header = Vec::new();
        let mut buffer = [0; 1024];
        let deadline = (Instant::now() + Duration::from_secs(1)).min(expires);
        while Instant::now() < deadline && header.len() < 8192 {
            match stream.read(&mut buffer) {
                Ok(n) if n > 0 => header.extend_from_slice(&buffer[..n]),
                _ => break,
            }
            if header.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let code = if header.ends_with(b"\r\n\r\n") {
            std::str::from_utf8(&header)
                .ok()
                .and_then(|request| callback_code(request, port, &state))
        } else {
            None
        };
        let (status, body) = if code.is_some() {
            ("200 OK", "Authorization received. Return to 1CE Desktop.")
        } else {
            ("400 Bad Request", "Invalid authorization response.")
        };
        let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        if let Some(code) = code {
            return Ok(code);
        }
    }
    Err("Browser authorization expired. Try connecting again.".into())
}

/// Opens a web address in the browser or a folder in Explorer. Never pass a file: it would run.
#[cfg(windows)]
pub(crate) fn shell_open(target: impl AsRef<std::ffi::OsStr>) -> bool {
    use std::{os::windows::ffi::OsStrExt, ptr::null};
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let wide: Vec<u16> = target.as_ref().encode_wide().chain([0]).collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            null(),
            wide.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    result as isize > 32
}
#[cfg(not(windows))]
pub(crate) fn shell_open(_: impl AsRef<std::ffi::OsStr>) -> bool {
    false
}

#[cfg(windows)]
fn open_browser(url: &Url) -> Result<(), String> {
    // The URL is constructed from the fixed consent origin and encoded parameters.
    let opened = shell_open(url.as_str());
    let failed = || "Could not open the 1CE authorization page.".into();
    opened.then_some(()).ok_or_else(failed)
}

#[cfg(not(windows))]
fn open_browser(_: &Url) -> Result<(), String> {
    Err("Desktop upload is available on Windows.".into())
}

#[tauri::command]
pub(crate) async fn authorize_desktop_upload(state: State<'_, UploadState>) -> Result<u64, String> {
    let mut session = state
        .0
        .try_lock()
        .map_err(|_| "A 1CE operation is already running.")?;
    let client = client()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|_| "Unable to open local browser authorization.")?;
    let port = listener
        .local_addr()
        .map_err(|_| "Unable to identify the authorization port.")?
        .port();
    let verifier = random_parameter()?;
    let nonce = random_parameter()?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = Url::parse(CONSENT).map_err(|_| "Invalid 1CE consent URL.")?;
    url.query_pairs_mut()
        .append_pair("code_challenge", &challenge)
        .append_pair("state", &nonce)
        .append_pair("port", &port.to_string());
    open_browser(&url)?;
    let code = tauri::async_runtime::spawn_blocking(move || await_callback(listener, port, nonce))
        .await
        .map_err(|_| "Local authorization failed.")??;
    let authorized = exchange_token(&client, API, &code, &verifier).await?;
    let account = authorized.account;
    *session = Some(authorized);
    Ok(account)
}

async fn exchange_token(
    client: &Client,
    origin: &str,
    code: &str,
    verifier: &str,
) -> Result<Session, String> {
    let response = client
        .post(format!("{origin}/auth/desktop-upload/token"))
        .timeout(Duration::from_secs(20))
        .json(&json!({ "code": code, "codeVerifier": verifier }))
        .send()
        .await
        .map_err(|_| "Could not connect to 1CE V2 to authorize upload.")?;
    let token: TokenResponse = reply(response, "Authorize upload").await?;
    let account = token.account_id.number()?;
    if !token_shape(&token.access_token) || !(1..=1800).contains(&token.expires_in) {
        return Err("Invalid desktop authorization returned by 1CE V2.".into());
    }
    Ok(Session {
        token: token.access_token,
        account,
        expires: Instant::now() + Duration::from_secs(token.expires_in),
    })
}

#[tauri::command]
pub(crate) fn desktop_upload_account(state: State<UploadState>) -> Option<u64> {
    state
        .0
        .try_lock()
        .ok()?
        .as_ref()
        .filter(|value| value.expires > Instant::now())
        .map(|value| value.account)
}

#[tauri::command]
pub(crate) async fn disconnect_desktop_upload(state: State<'_, UploadState>) -> Result<(), String> {
    let mut session = state
        .0
        .try_lock()
        .map_err(|_| "A 1CE operation is already running.")?;
    if let Some(value) = session
        .as_ref()
        .filter(|value| value.expires > Instant::now())
    {
        let response = client()?
            .post(format!("{API}/auth/desktop-upload/revoke"))
            .bearer_auth(&value.token)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|_| "Could not disconnect from 1CE V2. Try again.")?;
        if !response.status().is_success() && response.status() != StatusCode::UNAUTHORIZED {
            return Err(status_error(response.status(), "Disconnect"));
        }
    }
    *session = None;
    Ok(())
}

fn status_error(status: StatusCode, stage: &str) -> String {
    if status == StatusCode::UNAUTHORIZED {
        return "1CE authorization expired. Reconnect the same account and retry.".into();
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        return "1CE upload limit reached. Wait before retrying.".into();
    }
    format!("{stage} failed (HTTP {}).", status.as_u16())
}

async fn reply<T: serde::de::DeserializeOwned>(
    response: Response,
    stage: &str,
) -> Result<T, String> {
    if !response.status().is_success() {
        return Err(status_error(response.status(), stage));
    }
    response
        .json()
        .await
        .map_err(|_| format!("{stage} returned an invalid 1CE response."))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileMetadata {
    pub(crate) kind: &'static str,
    pub(crate) name: String,
    pub(crate) content_type: &'static str,
    pub(crate) size: u64,
    pub(crate) sha256: String,
}

pub(crate) struct Asset {
    pub(crate) metadata: FileMetadata,
    pub(crate) file: tokio::fs::File,
}

pub(crate) async fn asset(path: &str, kind: &'static str) -> Result<Asset, String> {
    let path = crate::render::regular_path(Path::new(path), false)?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or("Invalid upload filename.")?
        .to_owned();
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let (content_type, limit) = match (kind, extension.as_str()) {
        ("audio", "mp3") => ("audio/mpeg", 150),
        ("audio", "wav") => ("audio/wav", 150),
        ("stems", "zip") => ("application/zip", 250),
        _ => return Err("Select MP3 or WAV audio and an optional stems ZIP.".into()),
    };
    if name.encode_utf16().count() > 240 || name.chars().any(char::is_control) {
        return Err("Upload filename is invalid or too long.".into());
    }
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|_| "Unable to open the selected file.")?;
    let size = file
        .metadata()
        .await
        .map_err(|_| "Unable to read the selected file size.")?
        .len();
    if size == 0 || size > limit * 1024 * 1024 {
        return Err(format!("{kind} must be between 1 byte and {limit} MiB."));
    }
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 128 * 1024];
    let mut read = 0;
    loop {
        let count = file
            .read(&mut buffer)
            .await
            .map_err(|_| "Unable to read the selected file.")?;
        if count == 0 {
            break;
        }
        read += count as u64;
        if read > size {
            return Err("The selected file changed while hashing.".into());
        }
        digest.update(&buffer[..count]);
    }
    if read != size {
        return Err("The selected file changed while hashing.".into());
    }
    file.rewind()
        .await
        .map_err(|_| "Unable to reset the selected file.")?;
    Ok(Asset {
        metadata: FileMetadata {
            kind,
            name,
            content_type,
            size,
            sha256: format!("{:x}", digest.finalize()),
        },
        file,
    })
}

#[derive(Deserialize, Serialize)]
struct SavedAsset {
    sha256: String,
    id: u64,
    ready: bool,
}

#[derive(Deserialize, Serialize)]
struct Journal {
    account: u64,
    audio: Option<SavedAsset>,
    stems: Option<SavedAsset>,
}

impl Journal {
    fn load(path: &Path, account: u64) -> Result<Self, String> {
        match fs::read(path) {
            Ok(bytes) => {
                let draft: Self = serde_json::from_slice(&bytes)
                    .map_err(|_| "The upload retry record could not be read.")?;
                if draft.account != account {
                    return Err("This upload was started with a different 1CE account. Connect that account to resume it.".into());
                }
                Ok(draft)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                account,
                audio: None,
                stems: None,
            }),
            Err(_) => Err("The upload retry record is unavailable.".into()),
        }
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let dir = path.parent().ok_or("Invalid upload retry path.")?;
        let fail = |_| "Could not save the upload retry record.";
        fs::create_dir_all(dir).map_err(fail)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(fail)?;
        serde_json::to_writer(temp.as_file_mut(), self)
            .map_err(|_| "Could not serialize the upload retry record.")?;
        temp.as_file().sync_all().map_err(fail)?;
        temp.persist(path)
            .map_err(|_| "Could not commit the upload retry record.")?;
        Ok(())
    }

    fn record(
        &mut self,
        path: &Path,
        metadata: &FileMetadata,
        id: u64,
        ready: bool,
    ) -> Result<(), String> {
        let entry = if metadata.kind == "audio" {
            &mut self.audio
        } else {
            &mut self.stems
        };
        *entry = Some(SavedAsset {
            sha256: metadata.sha256.clone(),
            id,
            ready,
        });
        self.save(path)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitResponse {
    id: Id,
    upload_url: Option<String>,
    #[serde(default)]
    reused: bool,
}

#[derive(Deserialize)]
struct CompleteResponse {
    id: Id,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct BeatResponse {
    id: String,
    #[serde(default)]
    reused: bool,
}

pub(crate) fn storage_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "Invalid signed storage URL.")?;
    if url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|host| host.ends_with(".r2.cloudflarestorage.com"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return Err("Invalid signed storage URL.".into());
    }
    Ok(url)
}

struct UploadApi<'a> {
    client: Client,
    origin: &'a str,
    token: &'a str,
    signed_url: fn(&str) -> Result<Url, String>,
}

impl UploadApi<'_> {
    fn post(&self, route: &str) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}{route}", self.origin))
            .bearer_auth(self.token)
    }

    async fn complete(&self, id: u64, resuming: bool) -> Result<Option<u64>, String> {
        let response = self
            .post(&format!("{FILES}/{id}/complete"))
            .send()
            .await
            .map_err(|_| "Could not verify the upload with 1CE V2. Retry with the same files.")?;
        if resuming {
            match response.status() {
                StatusCode::NOT_FOUND | StatusCode::GONE => return Ok(None),
                StatusCode::CONFLICT => {
                    let details: serde_json::Value = response
                        .json()
                        .await
                        .map_err(|_| "Could not inspect retry state.")?;
                    if matches!(
                        details.get("error").and_then(|value| value.as_str()),
                        Some("Upload not found in storage" | "Invalid upload state")
                    ) {
                        return Ok(None);
                    }
                    return Err("1CE is still verifying this file. Retry shortly.".into());
                }
                _ => {}
            }
        }
        let completed: CompleteResponse = reply(response, "Verify file").await?;
        Ok(Some(completed.id.number()?))
    }

    async fn upload(
        &self,
        asset: Asset,
        journal: &mut Journal,
        path: &Path,
    ) -> Result<u64, String> {
        let Asset { metadata, file } = asset;
        let saved = if metadata.kind == "audio" {
            &journal.audio
        } else {
            &journal.stems
        };
        if let Some(previous) = saved
            .as_ref()
            .filter(|entry| entry.sha256 == metadata.sha256)
        {
            if previous.ready {
                return Ok(previous.id);
            }
            if let Some(id) = self.complete(previous.id, true).await? {
                journal.record(path, &metadata, id, true)?;
                return Ok(id);
            }
        }
        let response = self
            .post(&format!("{FILES}/init"))
            .json(&metadata)
            .send()
            .await
            .map_err(|_| "Could not start the upload with 1CE V2.")?;
        let init: InitResponse = reply(response, "Start upload").await?;
        let id = init.id.number()?;
        journal.record(path, &metadata, id, init.reused)?;
        if init.reused {
            return Ok(id);
        }
        let url = (self.signed_url)(
            init.upload_url
                .as_deref()
                .ok_or("1CE did not return a signed storage URL.")?,
        )?;
        let response = self
            .client
            .put(url)
            .header(reqwest::header::CONTENT_TYPE, metadata.content_type)
            .header(reqwest::header::CONTENT_LENGTH, metadata.size)
            .body(reqwest::Body::wrap_stream(ReaderStream::new(
                file.take(metadata.size),
            )))
            .send()
            .await
            .map_err(|_| {
                "File transfer to 1CE storage was interrupted. Retry with the same files."
            })?;
        if !response.status().is_success() {
            return Err(format!(
                "1CE storage rejected the file (HTTP {}). Retry with the same files.",
                response.status().as_u16()
            ));
        }
        let verified = self
            .complete(id, false)
            .await?
            .ok_or("1CE did not verify the uploaded file.")?;
        journal.record(path, &metadata, verified, true)?;
        Ok(verified)
    }

    async fn create_beat(
        &self,
        title: &str,
        audio: u64,
        stems: Option<u64>,
    ) -> Result<BeatResponse, String> {
        let response = self
            .post(&format!("{FILES}/beats"))
            // expectedTrackType: the export always makes a beat; 1CE refuses instead of reusing a song
            .json(&json!({
                "title": title,
                "audioFileId": audio,
                "stemsFileId": stems,
                "expectedTrackType": "beat"
            }))
            .send()
            .await
            .map_err(|_| "Could not confirm the beat with 1CE V2. Retry with the same files.")?;
        if response.status() == StatusCode::CONFLICT {
            let details: serde_json::Value = response.json().await.unwrap_or_default();
            if details.get("code").and_then(|value| value.as_str()) == Some("track_type_mismatch") {
                return Err("This audio is already a song with vocals on 1CE, not a beat. Nothing was changed.".into());
            }
            return Err(
                match details.get("error").and_then(|value| value.as_str()) {
                    Some("Beat is in Trash. Restore it first.") => {
                        "This beat is in Trash. Restore it on 1CE and try again."
                    }
                    Some("This audio already has a published beat") => {
                        "This audio already belongs to a published beat on 1CE."
                    }
                    Some("This audio already has a beat with different stems") => {
                        "This audio already has a beat with different stems on 1CE."
                    }
                    _ => "1CE could not save this beat because it conflicts with an existing item.",
                }
                .into(),
            );
        }
        let beat: BeatResponse = reply(response, "Save private beat").await?;
        if beat.id.is_empty() || beat.id.len() > 64 {
            return Err("Invalid beat ID returned by 1CE V2.".into());
        }
        Ok(beat)
    }
}

#[tauri::command]
pub(crate) async fn upload_private_beat(
    app: tauri::AppHandle,
    state: State<'_, UploadState>,
    account: u64,
    title: String,
    audio_path: String,
    stems_path: Option<String>,
) -> Result<BeatResponse, String> {
    let mut session = state
        .0
        .try_lock()
        .map_err(|_| "A 1CE operation is already running.")?;
    let value = session
        .as_ref()
        .filter(|value| value.account == account && value.expires > Instant::now())
        .ok_or("Reconnect the same 1CE account before uploading.")?;
    let title = title.trim();
    if title.is_empty() || title.encode_utf16().count() > 180 {
        return Err("Enter a beat title up to 180 characters.".into());
    }
    let audio = asset(&audio_path, "audio").await?;
    let stems = match stems_path {
        Some(path) => Some(asset(&path, "stems").await?),
        None => None,
    };
    let retry_path = app
        .path()
        .app_data_dir()
        .map_err(|_| "The upload retry folder is unavailable.")?
        .join("v2-upload-retries")
        .join(format!("{}.json", audio.metadata.sha256));
    let mut journal = Journal::load(&retry_path, account)?;
    journal.save(&retry_path)?;
    let api = UploadApi {
        client: client()?,
        origin: API,
        token: &value.token,
        signed_url: storage_url,
    };
    let result = async {
        let audio_id = api.upload(audio, &mut journal, &retry_path).await?;
        let stems_id = match stems {
            Some(stems) => Some(api.upload(stems, &mut journal, &retry_path).await?),
            None => None,
        };
        api.create_beat(title, audio_id, stems_id).await
    }
    .await;
    if matches!(&result, Err(error) if error.starts_with("1CE authorization expired.")) {
        *session = None;
    }
    result
}

/// Uploads an exported beat for a connected app (Claude or ChatGPT through the 1CE MCP).
/// Same files, retry record and private beat as the Export tab, but with the access token of
/// the Studio's "Sign in with 1CE" session instead of the upload consent. Returns the beat ID.
pub(crate) async fn upload_beat_with_access(
    app: &tauri::AppHandle,
    origin: &str,
    token: &str,
    account: &str,
    title: &str,
    audio_path: &str,
    stems_path: Option<&str>,
) -> Result<String, String> {
    let retries = app
        .path()
        .app_data_dir()
        .map_err(|_| "The upload retry folder is unavailable.")?
        .join("connected-apps-uploads");
    let api = UploadApi {
        client: client()?,
        origin,
        token,
        signed_url: storage_url,
    };
    upload_beat_in(&api, &retries, account, title, audio_path, stems_path)
        .await
        .map(|beat| beat.id)
}

pub(crate) const SIGN_IN: &str = "Sign in with 1CE in Settings to upload.";
pub(crate) const SIGN_IN_AGAIN: &str =
    "Your 1CE sign-in expired. Sign in with 1CE again in Settings.";

/// The access token of the Studio's "Sign in with 1CE" session. The Studio keeps the refresh
/// token and renews the access token; this process never stores either.
pub(crate) struct StudioAccess {
    pub(crate) token: String,
    pub(crate) api: String,
    pub(crate) account: String,
}

/// Requests to the Studio on this computer.
pub(crate) fn local_client() -> Result<Client, String> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(40))
        .build()
        .map_err(|_| "Could not initialize the 1CE connection.".into())
}

/// Reads the Studio's `/api/app/acesso` reply.
fn studio_access_from(status: u16, body: &serde_json::Value) -> Result<StudioAccess, String> {
    match status {
        200 => {}
        401 | 409 => return Err(SIGN_IN.into()),
        429 => return Err("1CE asked for a pause. Try again in a few minutes.".into()),
        503 => return Err("No connection to 1CE. Check the internet and try again.".into()),
        _ => return Err("1CE Desktop could not check your 1CE sign-in. Try again.".into()),
    }
    let token = body
        .get("token")
        .and_then(serde_json::Value::as_str)
        .filter(|token| crate::connected_apps::access_shape(token))
        .ok_or("The Studio returned an invalid 1CE sign-in.")?;
    let api = body
        .get("api")
        .and_then(serde_json::Value::as_str)
        .and_then(crate::connected_apps::valid_api)
        .ok_or("The Studio uses an invalid 1CE address.")?;
    let account: String = body
        .get("conta")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("sessao")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(32)
        .collect();
    Ok(StudioAccess {
        token: token.to_owned(),
        api,
        account,
    })
}

pub(crate) const STUDIO_STARTING: &str = "1CE Desktop is still starting. Try again in a moment.";

/// Asks the Studio for its 1CE access token; `old` is a token that 1CE refused, so the Studio
/// renews it.
pub(crate) async fn studio_access(
    app: &tauri::AppHandle,
    old: Option<&str>,
) -> Result<StudioAccess, String> {
    let key = crate::studio::local_token(app).ok_or(STUDIO_STARTING)?;
    let mut request = local_client()?
        .get(format!(
            "http://127.0.0.1:{}/api/app/acesso",
            crate::studio::PORT
        ))
        .header("X-Studio-Token", key);
    if let Some(old) = old {
        request = request.header("X-Studio-Antigo", old);
    }
    let response = request
        .send()
        .await
        .map_err(|_| "1CE Desktop could not check your 1CE sign-in. Try again.")?;
    let status = response.status().as_u16();
    let body: serde_json::Value = response.json().await.unwrap_or_default();
    studio_access_from(status, &body)
}

/// One upload with the Studio's access token; when 1CE refuses it, one more with a renewed one.
async fn with_studio_access<A, AF, U, UF>(
    mut access: A,
    mut upload: U,
) -> Result<BeatResponse, String>
where
    A: FnMut(Option<String>) -> AF,
    AF: std::future::Future<Output = Result<StudioAccess, String>>,
    U: FnMut(StudioAccess) -> UF,
    UF: std::future::Future<Output = Result<BeatResponse, String>>,
{
    let mut refused = None;
    for _ in 0..2 {
        let current = access(refused.take()).await?;
        let token = current.token.clone();
        match upload(current).await {
            Err(error) if error.starts_with("1CE authorization expired") => refused = Some(token),
            result => return result,
        }
    }
    Err(SIGN_IN_AGAIN.into())
}

/// Uploads from the Studio's Export tab with the Studio's "Sign in with 1CE" session, the same
/// sign-in that Claude and ChatGPT exports use. No second browser authorization.
#[tauri::command]
pub(crate) async fn upload_signed_in_beat(
    app: tauri::AppHandle,
    state: State<'_, UploadState>,
    title: String,
    audio_path: String,
    stems_path: Option<String>,
) -> Result<BeatResponse, String> {
    let _busy = state
        .0
        .try_lock()
        .map_err(|_| "A 1CE operation is already running.")?;
    let retries = app
        .path()
        .app_data_dir()
        .map_err(|_| "The upload retry folder is unavailable.")?
        .join("connected-apps-uploads");
    let (app, retries) = (&app, &retries);
    let (title, audio_path, stems_path) = (&title, &audio_path, stems_path.as_deref());
    with_studio_access(
        |old| async move { studio_access(app, old.as_deref()).await },
        |access| async move {
            let api = UploadApi {
                client: client()?,
                origin: &access.api,
                token: &access.token,
                signed_url: storage_url,
            };
            upload_beat_in(
                &api,
                retries,
                &access.account,
                title,
                audio_path,
                stems_path,
            )
            .await
        },
    )
    .await
}

async fn upload_beat_in(
    api: &UploadApi<'_>,
    retries: &Path,
    account: &str,
    title: &str,
    audio_path: &str,
    stems_path: Option<&str>,
) -> Result<BeatResponse, String> {
    let title = title.trim();
    if title.is_empty() || title.encode_utf16().count() > 180 {
        return Err("The beat title must have 1 to 180 characters.".into());
    }
    let audio = asset(audio_path, "audio").await?;
    let stems = match stems_path {
        Some(path) => Some(asset(path, "stems").await?),
        None => None,
    };
    // One record per 1CE account: file IDs from another account never resume here.
    let tag: String = account
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(32)
        .collect();
    let retry_path = retries.join(format!("{tag}-{}.json", audio.metadata.sha256));
    let mut journal = Journal::load(&retry_path, 0)?;
    journal.save(&retry_path)?;
    let audio_id = api.upload(audio, &mut journal, &retry_path).await?;
    let stems_id = match stems {
        Some(stems) => Some(api.upload(stems, &mut journal, &retry_path).await?),
        None => None,
    };
    api.create_beat(title, audio_id, stems_id).await
}

#[cfg(test)]
#[path = "desktop_upload_tests.rs"]
mod tests;
