//! The 1CE requests of a send. Every failure says what comes next: try again later, renew the
//! sign-in, or stop for a person.
use crate::desktop_upload::Asset;
use reqwest::{Client, StatusCode, Url};
use serde_json::{json, Value};
use std::{
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};
use tokio_util::io::ReaderStream;

const FILES: &str = "/api/library/files";
pub(super) const OFFLINE: &str = "No connection to 1CE. The files are safe on this PC.";
const BUSY: &str = "1CE is busy right now. The files are safe on this PC.";
const IN_TRASH: &str = "This beat is in Trash on 1CE. Restore it there and try again.";

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Fail {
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
    },
    Cancelled,
}
impl Fail {
    pub(super) fn later(message: impl Into<String>) -> Self {
        Fail::Later {
            message: message.into(),
            after: None,
        }
    }
    pub(super) fn stop(message: impl Into<String>) -> Self {
        Fail::Stop {
            message: message.into(),
            destination: false,
        }
    }
    /// The reason, for an answer that goes straight to the screen.
    pub(super) fn text(self) -> String {
        match self {
            Fail::Later { message, .. } | Fail::Stop { message, .. } => message,
            Fail::Expired | Fail::Resend | Fail::Cancelled => OFFLINE.into(),
        }
    }
    pub(super) fn destination(message: impl Into<String>) -> Self {
        Fail::Stop {
            message: message.into(),
            destination: true,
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

pub(super) struct Cloud {
    pub(super) client: Client,
    pub(super) origin: String,
    pub(super) token: String,
    pub(super) signed_url: fn(&str) -> Result<Url, String>,
}

pub(super) struct Placed {
    pub(super) beat: String,
    pub(super) reused: bool,
    /// How many beats the pack has now.
    pub(super) tracks: Option<u64>,
}

fn id(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
    .filter(|id| *id > 0)
}
fn text(body: &Value, field: &str) -> String {
    let value = body.get(field).and_then(Value::as_str).unwrap_or_default();
    value.to_owned()
}
/// A plain reason for an answer that this app does not expect.
fn unexpected(stage: &str, status: StatusCode) -> Fail {
    Fail::stop(format!("{stage} failed on 1CE (code {}).", status.as_u16()))
}

impl Cloud {
    async fn post(&self, route: &str, body: Option<&Value>) -> Result<(StatusCode, Value), Fail> {
        let mut request = self
            .client
            .post(format!("{}{route}", self.origin))
            .bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(|_| Fail::later(OFFLINE))?;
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
            429 if text(&body, "error") == "Account upload quota reached" => Err(Fail::stop(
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

    /// `Ok(None)`: this upload cannot go on, start it again.
    pub(super) async fn complete(&self, file: u64, resuming: bool) -> Result<Option<u64>, Fail> {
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
    pub(super) async fn init(&self, asset: &Asset) -> Result<(u64, Option<Url>), Fail> {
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

    pub(super) async fn put(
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

    pub(super) async fn beat(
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

    pub(super) async fn new_pack(&self, title: &str, import: &str) -> Result<String, Fail> {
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

    pub(super) async fn pack_beat(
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
    pub(super) async fn attach_wav(&self, audio: u64, wav: u64) -> Result<bool, Fail> {
        let route = format!("{FILES}/{audio}/wav");
        let (status, body) = self.post(&route, Some(&json!({"wavFileId": wav}))).await?;
        if status.is_success() {
            return Ok(true);
        }
        match (status.as_u16(), text(&body, "error").as_str()) {
            (409, "This beat already has a different WAV") => Ok(false),
            (409, "Beat is in Trash. Restore it first.") => Err(Fail::stop(IN_TRASH)),
            (404, "Beat not found") => Err(Fail::stop(
                "The beat is not on 1CE anymore, so the WAV has no place to go.",
            )),
            (400, _) => Err(Fail::Resend),
            _ => Err(unexpected("Adding the WAV", status)),
        }
    }
}

/// Why 1CE did not save the beat, and what can be done about it.
fn refused(status: StatusCode, body: &Value) -> Fail {
    if text(body, "code") == "track_type_mismatch" {
        return Fail::stop(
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
