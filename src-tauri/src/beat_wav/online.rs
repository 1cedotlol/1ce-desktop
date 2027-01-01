//! What 1CE has for a beat: its audio, its WAV, its stems.
use crate::{
    connected_apps::uuid_shape,
    fl_send::cloud::{id, stems_binding, text, unexpected, Cloud, Fail, FILES},
};
use serde_json::Value;
use tauri::async_runtime::block_on;

pub(crate) use crate::fl_send::cloud::GONE;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Online {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(super) track_type: Option<String>,
    /// The audio that plays: an MP3, or a WAV that was uploaded as it is.
    pub(crate) audio: u64,
    /// The WAV next to the MP3, and its size.
    pub(crate) wav: Option<(u64, u64)>,
    pub(crate) stems: Option<u64>,
}
impl Online {
    fn read(row: &Value) -> Option<Self> {
        let number = |field: &str| id(row.get(field));
        let track_type = row.get("track_type").and_then(Value::as_str);
        Some(Online {
            id: Some(text(row, "id")).filter(|id| uuid_shape(id))?,
            title: text(row, "title"),
            track_type: track_type.map(str::to_owned),
            audio: number("audio_file_id")?,
            wav: number("wav_file_id").map(|file| (file, number("wav_size").unwrap_or(0))),
            stems: number("stems_file_id"),
        })
    }
}

/// Asks about several beats, eight at a time. The first failure ends it.
pub(crate) fn each<T: Sync, R: Send>(
    items: &[T],
    ask: impl Fn(&T) -> Result<R, Fail> + Sync,
) -> Result<Vec<R>, Fail> {
    let mut all = Vec::new();
    for some in items.chunks(8) {
        let answers: Vec<_> = std::thread::scope(|scope| {
            let asked: Vec<_> = some.iter().map(|item| scope.spawn(|| ask(item))).collect();
            let lost = || Err(Fail::stop("Reading the beats failed."));
            let ended = asked.into_iter().map(|asked| asked.join());
            ended
                .map(|answer| answer.unwrap_or_else(|_| lost()))
                .collect()
        });
        for answer in answers {
            all.push(answer?);
        }
    }
    Ok(all)
}

pub(crate) fn row(cloud: &Cloud, beat: &str) -> Result<Online, Fail> {
    if !uuid_shape(beat) {
        return Err(Fail::coded("beat_gone", GONE));
    }
    let (status, body) = block_on(cloud.get(&format!("{FILES}/beat/{beat}")))?;
    match status.as_u16() {
        200 => body.get("beat").and_then(Online::read),
        404 => return Err(Fail::coded("beat_gone", GONE)),
        _ => None,
    }
    .ok_or_else(|| unexpected("Reading the beat", status))
}
/// `Ok(None)` instead of a refusal when the beat is not there.
pub(crate) fn found(row: Result<Online, Fail>) -> Result<Option<Online>, Fail> {
    match row {
        Err(Fail::Stop {
            code: "beat_gone", ..
        }) => Ok(None),
        row => row.map(Some),
    }
}

/// The beats of a pack, in its order.
pub(super) fn pack(cloud: &Cloud, pack: &str) -> Result<Vec<Online>, Fail> {
    let gone = || Fail::coded("beat_gone", "This pack is not on 1CE anymore.");
    if !uuid_shape(pack) {
        return Err(gone());
    }
    let (status, body) = block_on(cloud.get(&format!("{FILES}/pack-tracks/{pack}")))?;
    match (status.as_u16(), body.get("beats").and_then(Value::as_array)) {
        (200, Some(beats)) => Ok(beats.iter().filter_map(Online::read).collect()),
        (404, _) => Err(gone()),
        _ => Err(unexpected("Reading the pack", status)),
    }
}

/// The newest beats and packs of the account, for what the other routes do not say.
pub(crate) struct Items(Value);
pub(crate) fn items(cloud: &Cloud) -> Result<Items, Fail> {
    let (status, body) = block_on(cloud.get(&format!("{FILES}/items")))?;
    if status.is_success() {
        Ok(Items(body))
    } else {
        Err(unexpected("Reading the Library", status))
    }
}
impl Items {
    fn find(&self, list: &str, id: &str) -> Option<&Value> {
        let rows = self.0.get(list)?.as_array()?;
        rows.iter()
            .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
    }
    pub(super) fn pack_title(&self, pack: &str) -> Option<String> {
        Some(text(self.find("packs", pack)?, "title"))
    }
    /// Whether the audio of the beat is a WAV itself, and its size.
    pub(crate) fn audio(&self, cloud: &Cloud, beat: &Online) -> Result<(bool, u64), Fail> {
        let known = self.find("beats", &beat.id).and_then(|row| {
            let same = id(row.get("audio_file_id")) == Some(beat.audio);
            let name = Some(text(row, "audio_name").to_lowercase()).filter(|name| !name.is_empty());
            Some((name.filter(|_| same)?, id(row.get("audio_size"))?))
        });
        match known {
            Some((name, size)) => Ok((name.ends_with(".wav"), size)),
            None => match block_on(cloud.peek(beat.audio)) {
                // a file that 1CE lost must not hide the other beats
                Err(Fail::Stop { .. }) => Ok((false, 0)),
                audio => audio,
            },
        }
    }
}

/// The checksum of the audio of a beat. `None`: 1CE does not take stems for this beat, because
/// it is published.
pub(super) fn fingerprint(cloud: &Cloud, beat: &Online) -> Result<Option<String>, Fail> {
    let (status, body) = block_on(cloud.get(&stems_binding(&beat.id)))?;
    let sha = text(&body, "audioSha256").to_lowercase();
    match status.as_u16() {
        404 => Ok(None),
        200 if id(body.get("audioFileId")) != Some(beat.audio) => {
            Err(Fail::later("The beat is changing on 1CE right now."))
        }
        200 if sha.len() == 64 => Ok(Some(sha)),
        _ => Err(unexpected("Reading the beat", status)),
    }
}
