//! The 1CE requests of a send, also used by the WAV jobs and the WhatsApp sends. Every failure
//! says what comes next: try again later, renew the sign-in, or stop for a person.
use crate::{
    desktop_upload::{
        storage_url, studio_access, Asset, StudioAccess, SIGN_IN, SIGN_IN_AGAIN, STUDIO_STARTING,
    },
    job_store::Refused,
};
use reqwest::{Client, Method, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::Duration,
};
use tauri::async_runtime::block_on;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, ReadBuf},
    time::timeout,
};
use tokio_util::io::ReaderStream;

pub(crate) const FILES: &str = "/api/library/files";
pub(crate) const OFFLINE: &str = "No connection to 1CE. The files are safe on this PC.";
const NO_SPACE: &str = "Could not save the file on this PC. Check the free space.";
const BUSY: &str = "1CE is busy right now. The files are safe on this PC.";
pub(crate) const IN_TRASH: &str = "This beat is in Trash on 1CE. Restore it there and try again.";
pub(crate) const GONE: &str = "This beat is not in your 1CE account, or it is in Trash.";
pub(crate) const KEPT_STEMS: &str = "The beat already had stems on 1CE, which were kept.";
pub(crate) const PUBLISHED: &str = "The beat is published, and 1CE does not take stems for it.";
const SONG: &str = "1CE has this audio as a song with vocals, so the stems were not added.";

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Fail {
    /// No internet or 1CE is busy: the app tries again by itself.
    Later {
        message: String,
        after: Option<u64>,
    },
    /// 1CE refused the access token; the Studio can renew it.
    Expired,
    /// An uploaded file is gone from 1CE: ask for the uploads again.
    Resend,
    /// Only a person can go on. `destination`: another destination can fix it.
    Stop {
        message: String,
        destination: bool,
        /// The same reason for the screen's code.
        code: &'static str,
    },
    Cancelled,
}
impl Fail {
    pub(crate) fn later(message: impl Into<String>) -> Self {
        Fail::Later {
            message: message.into(),
            after: None,
        }
    }
    pub(crate) fn stop(message: impl Into<String>) -> Self {
        Fail::coded("failed", message)
    }
    pub(crate) fn coded(code: &'static str, message: impl Into<String>) -> Self {
        Fail::Stop {
            message: message.into(),
            destination: false,
            code,
        }
    }
    /// The reason, for an answer that goes straight to the screen.
    pub(crate) fn text(self) -> String {
        match self {
            Fail::Later { message, .. } | Fail::Stop { message, .. } => message,
            Fail::Expired | Fail::Resend | Fail::Cancelled => OFFLINE.into(),
        }
    }
    pub(crate) fn destination(message: impl Into<String>) -> Self {
        Fail::Stop {
            message: message.into(),
            destination: true,
            code: "failed",
        }
    }
}
impl From<String> for Fail {
    fn from(message: String) -> Self {
        Fail::stop(message)
    }
}
impl From<Refused> for Fail {
    fn from(refused: Refused) -> Self {
        Fail::coded(refused.code, refused.error)
    }
}
/// For a command that asks 1CE and answers right away.
impl From<Fail> for Refused {
    fn from(fail: Fail) -> Self {
        match fail {
            Fail::Stop { message, code, .. } => Refused::new(code, message),
            Fail::Expired => Refused::new("signed_out", SIGN_IN_AGAIN),
            fail => Refused::new("offline", fail.text()),
        }
    }
}

/// Counts the bytes that left the disk, for the progress on screen, and stops on request.
struct Counted<R> {
    inner: R,
    sent: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}
impl<R: AsyncRead + Unpin> AsyncRead for Counted<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.stop.load(Ordering::Acquire) {
            return Poll::Ready(Err(std::io::Error::other("cancelled")));
        }
        let before = buffer.filled().len();
        let result = Pin::new(&mut self.inner).poll_read(context, buffer);
        let count = buffer.filled().len() - before;
        self.sent.fetch_add(count as u64, Ordering::Relaxed);
        result
    }
}

pub(crate) struct Cloud {
    pub(crate) client: Client,
    pub(crate) origin: String,
    pub(crate) token: String,
    pub(crate) signed_url: fn(&str) -> Result<Url, String>,
}

/// The connection of a worker, which has all the time to wait for one.
pub(crate) fn client() -> Client {
    loop {
        match crate::desktop_upload::client() {
            Ok(client) => return client,
            Err(_) => std::thread::sleep(Duration::from_secs(30)),
        }
    }
}

/// Where the sign-in comes from. Tests put a stand-in here.
pub(crate) trait SignIn {
    /// The sign-in of the Studio. `old`: a token that 1CE refused.
    fn access(&self, old: Option<&str>) -> Result<StudioAccess, String>;
    fn signed_url(&self) -> fn(&str) -> Result<Url, String>;
}
impl SignIn for tauri::AppHandle {
    fn access(&self, old: Option<&str>) -> Result<StudioAccess, String> {
        block_on(studio_access(self, old))
    }
    fn signed_url(&self) -> fn(&str) -> Result<Url, String> {
        storage_url
    }
}

/// Right after the app opens, the Studio needs a few seconds: a job that goes on by itself looks
/// again soon and not after the wait for a lost connection.
pub(crate) fn studio_starting() -> Fail {
    Fail::Later {
        message: STUDIO_STARTING.into(),
        after: Some(5),
    }
}
fn sign_in(error: String) -> Fail {
    match error.as_str() {
        SIGN_IN => Fail::coded("signed_out", error),
        STUDIO_STARTING => studio_starting(),
        _ => Fail::later(error),
    }
}

/// Runs `work` signed in, again after 1CE refuses the sign-in, and once more after an uploaded
/// file is gone from 1CE. `done` counts the finished steps: a renewed sign-in that finished
/// nothing is refused for another reason.
pub(crate) fn signed_in<T>(
    client: &Client,
    from: &(impl SignIn + ?Sized),
    done: impl Fn() -> Result<usize, Fail>,
    resend: impl Fn() -> Result<(), Fail>,
    work: impl Fn(&Cloud, &str) -> Result<T, Fail>,
) -> Result<T, Fail> {
    let mut access = from.access(None).map_err(sign_in)?;
    let mut renewed = None;
    let mut resent = false;
    loop {
        let cloud = Cloud {
            client: client.clone(),
            origin: access.api,
            token: access.token,
            signed_url: from.signed_url(),
        };
        match work(&cloud, &access.account) {
            Err(Fail::Expired) => {
                let steps = Some(done()?);
                if steps == renewed {
                    return Err(Fail::coded("signed_out", SIGN_IN_AGAIN));
                }
                renewed = steps;
                access = from.access(Some(&cloud.token)).map_err(sign_in)?;
            }
            Err(Fail::Resend) if !resent => {
                resent = true;
                resend()?;
                access = StudioAccess {
                    token: cloud.token,
                    api: cloud.origin,
                    account: access.account,
                };
            }
            Err(Fail::Resend) => {
                return Err(Fail::stop(
                    "1CE could not use the uploaded files. Try again in a few minutes.",
                ))
            }
            result => return result,
        }
    }
}

/// Asks 1CE for an answer that goes straight to the screen.
pub(crate) fn ask<T>(
    from: &(impl SignIn + ?Sized),
    work: impl Fn(&Cloud) -> Result<T, Fail>,
) -> Result<T, Refused> {
    let client = crate::desktop_upload::client()?;
    let answer = signed_in(&client, from, || Ok(0), || Ok(()), |cloud, _| work(cloud));
    answer.map_err(Refused::from)
}

/// How long to wait after `attempts` tries in a row without a finished step.
pub(crate) fn pause(attempts: u32, after: Option<u64>) -> u64 {
    let usual = match attempts {
        0 | 1 => 30,
        2 => 60,
        3 => 120,
        4 => 300,
        5 => 600,
        _ => 900,
    };
    after.map_or(usual, |after| after.clamp(5, 3600))
}

/// A file that 1CE gave a number to, saved so that a new try goes on with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Upload {
    pub(crate) id: u64,
    pub(crate) ready: bool,
}

pub(crate) struct Placed {
    pub(crate) beat: String,
    pub(crate) reused: bool,
    /// How many beats the pack has now.
    pub(crate) tracks: Option<u64>,
}

pub(crate) fn id(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
    .filter(|id| *id > 0)
}
pub(crate) fn text(body: &Value, field: &str) -> String {
    let value = body.get(field).and_then(Value::as_str).unwrap_or_default();
    value.to_owned()
}
/// A plain reason for an answer that this app does not expect.
pub(crate) fn unexpected(stage: &str, status: StatusCode) -> Fail {
    Fail::stop(format!("{stage} failed on 1CE (code {}).", status.as_u16()))
}

async fn answer(request: reqwest::RequestBuilder) -> Result<(StatusCode, Value), Fail> {
    read(request.send().await.map_err(|_| Fail::later(OFFLINE))?).await
}
async fn read(response: reqwest::Response) -> Result<(StatusCode, Value), Fail> {
    let status = response.status();
    let after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok());
    // a lost answer is not a refusal: the next attempt asks again
    let bytes = response.bytes().await.map_err(|_| Fail::later(OFFLINE))?;
    let body = serde_json::from_slice(&bytes).unwrap_or_default();
    match status.as_u16() {
        401 => Err(Fail::Expired),
        429 if text(&body, "error") == "Account upload quota reached" => Err(Fail::coded(
            "storage_full",
            "Your 1CE storage is full. Free some space on 1CE and try again.",
        )),
        429 => Err(Fail::Later {
            message: BUSY.into(),
            after,
        }),
        408 | 500..=599 => Err(Fail::later(BUSY)),
        _ => Ok((status, body)),
    }
}

impl Cloud {
    fn ask(&self, method: Method, route: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{route}", self.origin))
            .bearer_auth(&self.token)
    }
    pub(crate) async fn get(&self, route: &str) -> Result<(StatusCode, Value), Fail> {
        answer(self.ask(Method::GET, route)).await
    }
    pub(crate) async fn post(
        &self,
        route: &str,
        body: Option<&Value>,
    ) -> Result<(StatusCode, Value), Fail> {
        let mut request = self.ask(Method::POST, route);
        if let Some(body) = body {
            request = request.json(body);
        }
        answer(request).await
    }

    /// Whether an audio file of the account is a WAV, and its size, from its first bytes.
    pub(crate) async fn peek(&self, file: u64) -> Result<(bool, u64), Fail> {
        let request = self.ask(Method::GET, &format!("{FILES}/audio/{file}"));
        let lost = |_| Fail::later(OFFLINE);
        let answer = request.header("Range", "bytes=0-3").send().await;
        let mut answer = answer.map_err(lost)?;
        if !answer.status().is_success() {
            let (status, _) = read(answer).await?;
            return Err(unexpected("Reading the audio", status));
        }
        let range = answer.headers().get(reqwest::header::CONTENT_RANGE);
        let total = range
            .and_then(|range| range.to_str().ok()?.rsplit('/').next()?.parse().ok())
            .or(answer.content_length());
        let start = answer.chunk().await.map_err(lost)?.unwrap_or_default();
        Ok((start.starts_with(b"RIFF"), total.unwrap_or(0)))
    }

    /// Saves an audio file of the account, piece by piece. Gives back its checksum.
    pub(crate) async fn download(
        &self,
        file: u64,
        to: &Path,
        got: &AtomicU64,
        stop: &AtomicBool,
    ) -> Result<String, Fail> {
        let request = self
            .ask(Method::GET, &format!("{FILES}/audio/{file}"))
            .timeout(Duration::from_secs(28 * 60));
        let lost = || Fail::later(OFFLINE);
        let response = timeout(Duration::from_secs(60), request.send()).await;
        let mut response = response.map_err(|_| lost())?.map_err(|_| lost())?;
        match response.status().as_u16() {
            200 => {}
            404 => return Err(Fail::Resend),
            _ => {
                let (status, _) = read(response).await?;
                return Err(unexpected("Getting the audio", status));
            }
        }
        let disk = |_| Fail::coded("disk", NO_SPACE);
        let total = response.content_length();
        let mut out = tokio::fs::File::create(to).await.map_err(disk)?;
        let mut digest = Sha256::new();
        let mut size = 0;
        let mut quiet = 0;
        loop {
            if stop.load(Ordering::Acquire) {
                return Err(Fail::Cancelled);
            }
            let piece = match timeout(Duration::from_millis(500), response.chunk()).await {
                Ok(piece) => piece.map_err(|_| lost())?,
                Err(_) if quiet == 120 => return Err(lost()),
                Err(_) => {
                    quiet += 1;
                    continue;
                }
            };
            quiet = 0;
            let Some(piece) = piece else { break };
            digest.update(&piece);
            out.write_all(&piece).await.map_err(disk)?;
            size += piece.len() as u64;
            got.fetch_add(piece.len() as u64, Ordering::Relaxed);
        }
        out.sync_all().await.map_err(disk)?;
        if total.is_some_and(|total| total != size) {
            return Err(lost());
        }
        Ok(format!("{:x}", digest.finalize()))
    }

    /// Uploads one file. `save` notes its number as soon as 1CE gives one, and when it is ready.
    pub(crate) async fn upload(
        &self,
        asset: Asset,
        sent: &Arc<AtomicU64>,
        stop: &Arc<AtomicBool>,
        save: impl Fn(u64, bool) -> Result<(), Fail>,
    ) -> Result<u64, Fail> {
        let (file, url) = self.init(&asset).await?;
        save(file, url.is_none())?;
        let Some(url) = url else {
            return Ok(file);
        };
        self.put(url, asset, sent, stop).await?;
        let file = self
            .complete(file, false)
            .await?
            .ok_or_else(|| Fail::later("1CE did not keep the file. The app tries again."))?;
        save(file, true)?;
        Ok(file)
    }

    /// `Ok(None)`: this upload cannot go on, start it again.
    pub(crate) async fn complete(&self, file: u64, resuming: bool) -> Result<Option<u64>, Fail> {
        let (status, body) = self.post(&format!("{FILES}/{file}/complete"), None).await?;
        if status.is_success() {
            return id(body.get("id"))
                .map(Some)
                .ok_or_else(|| unexpected("Checking the file", status));
        }
        match (status.as_u16(), text(&body, "error").as_str()) {
            (404 | 410, _) => Ok(None),
            (409, "Upload not found in storage" | "Invalid upload state") if resuming => Ok(None),
            (409, _) => Err(Fail::later("1CE is still checking the file.")),
            _ => Err(unexpected("Checking the file", status)),
        }
    }

    /// Asks for an upload. `Ok((id, None))`: 1CE already has this exact file.
    async fn init(&self, asset: &Asset) -> Result<(u64, Option<Url>), Fail> {
        let body =
            serde_json::to_value(&asset.metadata).map_err(|_| Fail::stop("Invalid file."))?;
        let (status, body) = self.post(&format!("{FILES}/init"), Some(&body)).await?;
        if !status.is_success() {
            return Err(unexpected("Starting the upload", status));
        }
        let file = id(body.get("id")).ok_or_else(|| unexpected("Starting the upload", status))?;
        if body.get("reused").and_then(Value::as_bool) == Some(true) {
            return Ok((file, None));
        }
        let url = (self.signed_url)(&text(&body, "uploadUrl")).map_err(Fail::stop)?;
        Ok((file, Some(url)))
    }

    async fn put(
        &self,
        url: Url,
        asset: Asset,
        sent: &Arc<AtomicU64>,
        stop: &Arc<AtomicBool>,
    ) -> Result<(), Fail> {
        let body = Counted {
            inner: asset.file.take(asset.metadata.size),
            sent: sent.clone(),
            stop: stop.clone(),
        };
        let response = self
            .client
            .put(url)
            .header(reqwest::header::CONTENT_TYPE, asset.metadata.content_type)
            .header(reqwest::header::CONTENT_LENGTH, asset.metadata.size)
            // slow connections: as long as 1CE keeps an upload open
            .timeout(Duration::from_secs(28 * 60))
            .body(reqwest::Body::wrap_stream(ReaderStream::with_capacity(
                body,
                64 * 1024,
            )))
            .send()
            .await;
        if stop.load(Ordering::Acquire) {
            return Err(Fail::Cancelled);
        }
        match response {
            Ok(response) if response.status().is_success() => Ok(()),
            Ok(_) => Err(Fail::later(
                "1CE storage did not take the file. The app tries again.",
            )),
            Err(_) => Err(Fail::later(OFFLINE)),
        }
    }

    pub(crate) async fn beat(
        &self,
        title: &str,
        audio: u64,
        stems: Option<u64>,
    ) -> Result<Placed, Fail> {
        // expectedTrackType: 1CE refuses instead of reusing a song with vocals
        let body = json!({"title": title, "audioFileId": audio, "stemsFileId": stems, "expectedTrackType": "beat"});
        let (status, body) = self.post(&format!("{FILES}/beats"), Some(&body)).await?;
        if status.is_success() {
            return placed(text(&body, "id"), &body, None);
        }
        Err(refused(status, &body))
    }

    pub(crate) async fn new_pack(&self, title: &str, import: &str) -> Result<String, Fail> {
        let body = json!({"title": title, "beatIds": [], "importId": import});
        let (status, body) = self.post(&format!("{FILES}/packs"), Some(&body)).await?;
        let pack = text(&body, "id");
        if status.is_success() && crate::connected_apps::uuid_shape(&pack) {
            return Ok(pack);
        }
        Err(match status.as_u16() {
            409 => Fail::destination(
                "The new pack was renamed or moved to Trash on 1CE. Choose the destination again.",
            ),
            _ => unexpected("Creating the pack", status),
        })
    }

    pub(crate) async fn pack_beat(
        &self,
        pack: &str,
        title: &str,
        audio: u64,
        stems: Option<u64>,
    ) -> Result<Placed, Fail> {
        let body = json!({"title": title, "audioFileId": audio, "stemsFileId": stems});
        let route = format!("/api/library/projects/pack/{pack}/audio");
        let (status, body) = self.post(&route, Some(&body)).await?;
        if status.is_success() {
            let tracks = body.get("track_count").and_then(Value::as_u64);
            return placed(text(&body, "beatId"), &body, tracks);
        }
        Err(refused(status, &body))
    }

    /// Puts the WAV next to the MP3 of the beat. `false`: another WAV was already there and stays.
    pub(crate) async fn attach_wav(&self, audio: u64, wav: u64) -> Result<bool, Fail> {
        let route = format!("{FILES}/{audio}/wav");
        let (status, body) = self.post(&route, Some(&json!({"wavFileId": wav}))).await?;
        if status.is_success() {
            return Ok(true);
        }
        match (status.as_u16(), text(&body, "error").as_str()) {
            (409, "This beat already has a different WAV")
            | (409, "The audio of this beat is already a WAV") => Ok(false),
            (409, "Beat is in Trash. Restore it first.") => Err(Fail::coded("beat_gone", IN_TRASH)),
            (404, "Beat not found") => Err(Fail::coded(
                "beat_gone",
                "The beat is not on 1CE anymore, so the WAV has no place to go.",
            )),
            (400, _) => Err(Fail::Resend),
            _ => Err(unexpected("Adding the WAV", status)),
        }
    }

    /// Puts the stems on a beat whose audio still is `audio` (file and checksum). `false`: it had
    /// other stems, which stay. The same stems once more are fine. Code `beat_gone`: 1CE takes no
    /// stems for this beat; when it just said that the beat is there, the beat is published.
    pub(crate) async fn attach_stems(
        &self,
        beat: &str,
        track_type: Option<&str>,
        audio: (u64, &str),
        stems: (u64, &str),
    ) -> Result<bool, Fail> {
        let body = json!({
            "audioFileId": audio.0.to_string(), "audioSha256": audio.1,
            "stemsFileId": stems.0.to_string(), "stemsSha256": stems.1,
            "expectedTrackType": track_type,
        });
        let (status, body) = self.post(&stems_binding(beat), Some(&body)).await?;
        if text(&body, "code") == "track_type_mismatch" {
            return Err(refused(status, &body));
        }
        match (status.as_u16(), text(&body, "error").as_str()) {
            (200..=299, _) => Ok(true),
            (409, "This beat already has stems; existing stems were kept") => Ok(false),
            (409, "Beat audio no longer matches the approved binding") => Err(audio_changed()),
            (400, _) => Err(Fail::Resend),
            (404, _) => Err(Fail::coded("beat_gone", GONE)),
            _ => Err(unexpected("Adding the stems", status)),
        }
    }

    /// For a beat that 1CE said it already had: it keeps the beat and ignores the stems that came
    /// with it, so they go in a second request. Gives back why they are not on the beat, if so.
    pub(crate) async fn stems_of_reused(
        &self,
        beat: &str,
        audio: (u64, &str),
        stems: (u64, &str),
    ) -> Result<Option<&'static str>, Fail> {
        match self.attach_stems(beat, Some("beat"), audio, stems).await {
            Ok(added) => Ok((!added).then_some(KEPT_STEMS)),
            Err(Fail::Stop {
                code: "beat_gone", ..
            }) => Ok(Some(PUBLISHED)),
            Err(Fail::Stop { code: "song", .. }) => Ok(Some(SONG)),
            Err(fail) => Err(fail),
        }
    }
}

pub(crate) fn stems_binding(beat: &str) -> String {
    format!("/api/library/projects/beat/{beat}/stems-binding")
}
pub(crate) fn audio_changed() -> Fail {
    let changed = "The audio of this beat was replaced on 1CE. Try again to compare with it.";
    Fail::coded("audio_changed", changed)
}

/// Why 1CE did not save the beat, and what can be done about it.
fn refused(status: StatusCode, body: &Value) -> Fail {
    if text(body, "code") == "track_type_mismatch" {
        return Fail::coded(
            "song",
            "This audio is already a song with vocals on 1CE, not a beat. Nothing was changed.",
        );
    }
    match (status.as_u16(), text(body, "error").as_str()) {
        (409, "Beat is in Trash. Restore it first.") => Fail::stop(IN_TRASH),
        (409, "This audio already has a published beat") => {
            Fail::stop("This audio already belongs to a published beat on 1CE.")
        }
        (409, "This audio already has a beat with different stems") => {
            Fail::stop("This audio already has a beat with different stems on 1CE.")
        }
        (
            400,
            "Assets must be owned by you and ready"
            | "Audio must be owned by you and ready"
            | "Stems must be a ready ZIP owned by you",
        ) => Fail::Resend,
        (404, "Target pack not found") => {
            Fail::destination("This pack is not on 1CE anymore. Choose another destination.")
        }
        (400, "A pack cannot contain more than 100 beats") => {
            Fail::destination("This pack already has 100 beats. Choose another destination.")
        }
        _ => unexpected("Saving the beat", status),
    }
}

fn placed(beat: String, body: &Value, tracks: Option<u64>) -> Result<Placed, Fail> {
    if !crate::connected_apps::uuid_shape(&beat) {
        return Err(Fail::stop("1CE did not confirm the beat."));
    }
    Ok(Placed {
        beat,
        reused: body.get("reused").and_then(Value::as_bool) == Some(true),
        tracks,
    })
}
