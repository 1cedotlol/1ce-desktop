//! The whole flow against a stand-in 1CE on this computer: no FL Studio, no internet, no account.
use super::{
    job::{Details, KeyFrom, PartKind},
    *,
};
use crate::stand_in::{self, Answer};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Mutex,
};

const PACK: &str = "11111111-1111-4111-8111-111111111111";
const PERSON: &str = "0a1b2c3d4e5f";
const TOKEN: &str = "dsk_a_first-token-of-the-test";

#[derive(Default)]
struct Server {
    offline: bool,
    /// Routes that do their work but whose answer never arrives, once each.
    lost: Vec<&'static str>,
    refused_tokens: HashSet<String>,
    quota: bool,
    log: Vec<(String, Value)>,
    /// checksum, name, bytes arrived, ready
    files: Vec<(String, String, bool, bool)>,
    /// audio file, title, pack
    beats: Vec<(u64, String)>,
    packs: BTreeMap<String, (String, Vec<usize>)>,
    wavs: BTreeMap<u64, u64>,
    /// The stems of each audio file with a beat.
    stems: BTreeMap<u64, u64>,
}
impl Server {
    fn ready(&self, id: u64) -> bool {
        self.files.get(id as usize - 1).is_some_and(|file| file.3)
    }
    fn beat(&mut self, body: &Value) -> Option<(usize, bool)> {
        let audio = body["audioFileId"].as_u64().unwrap();
        let stems = body["stemsFileId"].as_u64();
        if !self.ready(audio) || stems.is_some_and(|stems| !self.ready(stems)) {
            return None;
        }
        if let Some(index) = self.beats.iter().position(|beat| beat.0 == audio) {
            return Some((index, true));
        }
        self.beats
            .push((audio, body["title"].as_str().unwrap().into()));
        // a beat that is there already keeps what it has, and the stems of the request are ignored
        self.stems.extend(stems.map(|stems| (audio, stems)));
        Some((self.beats.len() - 1, false))
    }
    fn answer(&mut self, method: &str, path: &str, body: &[u8], origin: &str) -> (u16, Value) {
        if method == "PUT" {
            let id: usize = path.rsplit('/').next().unwrap().parse().unwrap();
            assert_eq!(self.files[id - 1].0, format!("{:x}", Sha256::digest(body)));
            self.files[id - 1].2 = true;
            return (200, json!({}));
        }
        let body: Value = serde_json::from_slice(body).unwrap_or_default();
        let error = |code: u16, text: &str| (code, json!({ "error": text }));
        let beat_id = |index: usize| format!("22222222-2222-4222-8222-{index:012}");
        let parts: Vec<_> = path
            .trim_start_matches("/api/library/")
            .split('/')
            .collect();
        match parts.as_slice() {
            ["files", "init"] if self.quota => error(429, "Account upload quota reached"),
            ["files", "init"] => {
                let sha = body["sha256"].as_str().unwrap().to_owned();
                if let Some(id) = self.files.iter().position(|file| file.0 == sha && file.3) {
                    return (200, json!({"id": id + 1, "reused": true}));
                }
                self.files
                    .push((sha, body["name"].as_str().unwrap().into(), false, false));
                let id = self.files.len();
                (
                    201,
                    json!({"id": id, "uploadUrl": format!("{origin}/put/{id}")}),
                )
            }
            ["files", id, "complete"] => {
                let id: usize = id.parse().unwrap();
                match self.files.get_mut(id - 1) {
                    Some(file) if file.2 => {
                        file.3 = true;
                        (200, json!({ "id": id }))
                    }
                    Some(_) => error(409, "Upload not found in storage"),
                    None => error(404, "Upload not found"),
                }
            }
            ["files", "beats"] => {
                assert_eq!(body["expectedTrackType"], "beat");
                match self.beat(&body) {
                    Some((index, reused)) => (200, json!({"id": beat_id(index), "reused": reused})),
                    None => error(400, "Assets must be owned by you and ready"),
                }
            }
            ["files", "packs"] => {
                let id = body["importId"].as_str().unwrap().to_owned();
                let title = body["title"].as_str().unwrap().to_owned();
                let pack = self.packs.entry(id.clone()).or_insert((title, vec![]));
                assert_eq!(pack.0, body["title"].as_str().unwrap());
                (201, json!({ "id": id }))
            }
            ["projects", "pack", id, "audio"] => {
                if !self.packs.contains_key(*id) {
                    return error(404, "Target pack not found");
                }
                let Some((index, reused)) = self.beat(&body) else {
                    return error(400, "Audio must be owned by you and ready");
                };
                let beats = &mut self.packs.get_mut(*id).unwrap().1;
                let added = !beats.contains(&index);
                if added {
                    beats.push(index);
                }
                let count = beats.len();
                (
                    200,
                    json!({"id": id, "beatId": beat_id(index), "added": added, "track_count": count, "reused": reused}),
                )
            }
            ["projects", "beat", beat, "stems-binding"] => {
                let number = |field: &str| body[field].as_str().unwrap().parse().unwrap();
                let (audio, stems): (u64, u64) = (number("audioFileId"), number("stemsFileId"));
                let index = self.beats.iter().position(|beat| beat.0 == audio).unwrap();
                assert_eq!(*beat, beat_id(index));
                assert_eq!(body["audioSha256"], *self.files[audio as usize - 1].0);
                assert_eq!(body["stemsSha256"], *self.files[stems as usize - 1].0);
                if *self.stems.entry(audio).or_insert(stems) != stems {
                    return error(
                        409,
                        "This beat already has stems; existing stems were kept",
                    );
                }
                (200, json!({"reused": false}))
            }
            ["files", audio, "wav"] => {
                let wav = body["wavFileId"].as_u64().unwrap();
                assert!(self.ready(wav));
                let kept = *self.wavs.entry(audio.parse().unwrap()).or_insert(wav);
                if kept != wav {
                    return error(409, "This beat already has a different WAV");
                }
                (
                    200,
                    json!({"audioFileId": 1, "wavFileId": wav, "attached": true}),
                )
            }
            _ => error(404, "Not found"),
        }
    }
}

fn serve(server: Arc<Mutex<Server>>) -> String {
    stand_in::serve(move |request, own| {
        let mut server = server.lock().unwrap();
        if server.offline {
            return None;
        }
        let (method, path) = (&request.method, &request.path);
        let (status, answer) = if server.refused_tokens.contains(&request.access) {
            (401, json!({"error": "Expired"}))
        } else {
            let logged = serde_json::from_slice(&request.body).unwrap_or_default();
            server.log.push((format!("{method} {path}"), logged));
            server.answer(method, path, &request.body, own)
        };
        if let Some(index) = server.lost.iter().position(|route| path.ends_with(route)) {
            server.lost.remove(index);
            return None;
        }
        Some(Answer {
            status,
            head: "content-type: application/json\r\n".into(),
            body: answer.to_string().into_bytes(),
        })
    })
}

#[derive(Default)]
struct Studio {
    account: String,
    /// The app just opened and the Studio does not answer yet.
    starting: bool,
    signed_out: bool,
    archived: bool,
    /// The answer with the link never arrives, once.
    lost_link: bool,
    /// token, person, beat
    drafts: Vec<(String, String, String)>,
    renewed: usize,
}

/// The app around the two workers, without FL Studio.
struct Desk {
    origin: String,
    attempt: PathBuf,
    studio: Mutex<Studio>,
    /// What the next export ends as: state, message.
    ending: Mutex<(&'static str, &'static str)>,
    delivery: Mutex<Option<(ReviewedKey, bool)>>,
    detected: Option<(String, String)>,
    row: Mutex<Option<ExportJob>>,
    exports: Mutex<usize>,
    busy: Mutex<bool>,
}
fn key(root: &str, mode: &str, source: &str) -> ReviewedKey {
    ReviewedKey {
        root: root.into(),
        mode: mode.into(),
        confirmed: true,
        source: source.into(),
    }
}
impl SignIn for Desk {
    fn access(&self, old: Option<&str>) -> Result<StudioAccess, String> {
        let mut studio = self.studio.lock().unwrap();
        if studio.starting {
            return Err(STUDIO.into());
        }
        if studio.signed_out {
            return Err(SIGN_IN.into());
        }
        studio.renewed += usize::from(old.is_some());
        Ok(StudioAccess {
            token: format!("{TOKEN}-{}", studio.renewed),
            api: self.origin.clone(),
            account: studio.account.clone(),
        })
    }
    fn signed_url(&self) -> fn(&str) -> Result<Url, String> {
        |url| Url::parse(url).map_err(|error| error.to_string())
    }
}
impl Outside for Desk {
    fn studio(&self, route: &str, body: &Value) -> Result<Value, Fail> {
        let mut studio = self.studio.lock().unwrap();
        if studio.archived {
            let gone = json!({"erro": "This contact is archived.", "codigo": "contact"});
            return studio_answer(409, gone);
        }
        let text = |field: &str| body[field].as_str().unwrap().to_owned();
        if route == CONTACT {
            return studio_answer(
                200,
                json!({"id": text("contato"), "nome": "Test Person", "ig": "test"}),
            );
        }
        let draft = (text("token"), text("contato"), text("item"));
        if !studio.drafts.contains(&draft) {
            studio.drafts.push(draft);
        }
        if std::mem::take(&mut studio.lost_link) {
            return Err(Fail::later(STUDIO));
        }
        let url = format!("https://1ce.test/shared/{}", text("token"));
        studio_answer(200, json!({"id": "9f8e7d6c5b4a", "url": url}))
    }
    fn exporting(&self) -> bool {
        *self.busy.lock().unwrap()
    }
    fn start_export(&self, job: &Job) -> Result<(), String> {
        *self.exports.lock().unwrap() += 1;
        let (state, message) = *self.ending.lock().unwrap();
        *self.row.lock().unwrap() = Some(ExportJob {
            folder: job.project.folder.clone(),
            state: state.into(),
            message: message.into(),
            output: Some(self.attempt.to_string_lossy().into_owned())
                .filter(|_| !matches!(state, "failed" | "cancelled")),
            audio_exported: true,
            upload_ready: false,
            key_analysis: None,
            key_progress: Some(40),
            delivery: None,
            missing: None,
        });
        Ok(())
    }
    fn rows(&self) -> Vec<ExportJob> {
        self.row.lock().unwrap().iter().cloned().collect()
    }
    fn cancel_export(&self) {
        let mut row = self.row.lock().unwrap();
        row.as_mut().unwrap().state = "cancelled".into();
    }
    fn audio(&self, attempt: &Path) -> Result<Vec<AttemptAudio>, String> {
        let files = std::fs::read_dir(attempt).map_err(|error| error.to_string())?;
        Ok(files
            .map(|file| {
                let path = file.unwrap().path();
                let bytes = std::fs::read(&path).unwrap();
                AttemptAudio {
                    file: path.file_name().unwrap().to_string_lossy().into_owned(),
                    sha256: format!("{:x}", Sha256::digest(&bytes)),
                    bytes: bytes.len() as u64,
                }
            })
            .collect())
    }
    fn delivery(&self, _: &Path) -> Option<(ReviewedKey, bool)> {
        self.delivery.lock().unwrap().clone()
    }
    fn detected_key(&self, _: &Path) -> Option<(String, String)> {
        self.detected.clone()
    }
    fn deliver(&self, request: Request) -> Result<(), String> {
        if *self.busy.lock().unwrap() {
            return Err("Wait for the current export/delivery to finish".into());
        }
        *self.delivery.lock().unwrap() = Some((request.key, true));
        Ok(())
    }
}

struct World {
    shared: Shared,
    desk: Desk,
    server: Arc<Mutex<Server>>,
    client: reqwest::Client,
    folder: tempfile::TempDir,
}
fn world() -> World {
    let folder = tempfile::tempdir().unwrap();
    let attempt = folder.path().join("attempt");
    std::fs::create_dir_all(&attempt).unwrap();
    std::fs::write(attempt.join("master.mp3"), vec![3u8; 150_000]).unwrap();
    std::fs::write(attempt.join("master.wav"), vec![7u8; 400_000]).unwrap();
    let shared = Shared::default();
    shared.load(folder.path().join("fl-sends")).unwrap();
    let mut state = Server::default();
    state
        .packs
        .insert(PACK.into(), ("Winter loops".into(), vec![]));
    let server = Arc::new(Mutex::new(state));
    let desk = Desk {
        origin: serve(server.clone()),
        attempt,
        studio: Mutex::new(Studio {
            account: "one".into(),
            ..Studio::default()
        }),
        ending: Mutex::new(("delivered", "")),
        delivery: Mutex::new(Some((key("G", "minor", ""), true))),
        detected: None,
        row: Mutex::default(),
        exports: Mutex::default(),
        busy: Mutex::default(),
    };
    World {
        shared,
        desk,
        server,
        client: crate::desktop_upload::client().unwrap(),
        folder,
    }
}
fn to(value: Value) -> Destination {
    serde_json::from_value::<Destination>(value)
        .unwrap()
        .checked()
        .unwrap()
}
fn library() -> Destination {
    to(json!({"type": "library"}))
}
fn pack() -> Destination {
    to(json!({"type": "pack", "packId": PACK, "label": "Winter loops"}))
}
fn pitch() -> Destination {
    to(json!({"type": "pitch", "contact": PERSON}))
}
fn chosen_key(root: &str, mode: &str) -> Key {
    Key::sharp(root, mode)
}
impl World {
    fn queue(&self, title: &str, stems: bool, destination: Destination) -> String {
        let project = Project {
            folder: format!("C:\\Test projects\\{title}"),
            expected_file: format!("{title}.flp"),
            title: title.into(),
        };
        let template = crate::naming::DEFAULT_TEMPLATE.into();
        let job = Job::new(project, stems, template, destination, 140.).unwrap();
        self.shared.add(job).unwrap().id
    }
    fn export(&self, id: &str) -> Job {
        assert!(export::one(&self.shared, &self.desk, id));
        self.shared.get(id).unwrap()
    }
    fn confirm(&self, id: &str, to: Option<Destination>) -> Result<Job, String> {
        self.shared.change(id, |job| {
            job.confirm("SPENDALL".into(), 140., chosen_key("D#", "minor"), to)
        })
    }
    fn send(&self, id: &str) -> Job {
        send::one(&self.shared, &self.desk, &self.client, id);
        self.shared.get(id).unwrap()
    }
    fn retry(&self, id: &str, to: Option<Destination>) -> Result<Job, String> {
        self.shared.change(id, |job| job.retry(to))
    }
    /// A job that Ygor checked and sent on its way.
    fn confirmed(&self, destination: Destination) -> String {
        let id = self.queue("SPENDALL 140 @tof", false, destination);
        assert_eq!(self.export(&id).state, State::Review);
        self.confirm(&id, None).unwrap();
        id
    }
    fn server(&self) -> std::sync::MutexGuard<'_, Server> {
        self.server.lock().unwrap()
    }
    fn count(&self, route: &str) -> usize {
        let server = self.server();
        server
            .log
            .iter()
            .filter(|(line, _)| line.contains(route))
            .count()
    }
}

#[test]
fn library_beat_goes_up_with_the_checked_title_mp3_and_wav() {
    let world = world();
    let id = world.queue("SPENDALL 140 @tof", false, library());
    assert_eq!(world.shared.get(&id).unwrap().view()["state"], "queued");
    let review = world.export(&id).view();
    assert_eq!(review["state"], "review");
    assert_eq!(review["review"]["name"], "SPENDALL");
    assert_eq!(review["review"]["bpm"], 140.);
    assert_eq!(
        review["review"]["key"],
        json!({"root": "G", "mode": "minor"})
    );
    assert_eq!(review["review"]["keyFrom"], "detected");
    assert_eq!(review["review"]["title"], "SPENDALL 140 Gm @tof");
    assert_eq!(
        review["review"]["files"][1]["name"],
        "SPENDALL 140 Gm @tof.wav"
    );
    assert_eq!(review["can"]["confirm"], true);
    // nothing goes up before the click
    assert!(world.server().log.is_empty());
    let uploading = world.confirm(&id, None).unwrap().view();
    assert_eq!(
        uploading["progress"],
        json!({"file": "mp3", "sent": 0, "total": 550_000})
    );
    let done = world.send(&id).view();
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["message"], "In your 1CE Library");
    assert_eq!(done["result"]["beatReused"], false);
    assert_eq!(done["result"]["pack"], Value::Null);
    assert_eq!(done["can"]["remove"], true);
    let server = world.server();
    assert_eq!(server.beats, [(1, "SPENDALL 140 D#m @tof".to_owned())]);
    assert_eq!(server.wavs, BTreeMap::from([(1, 2)]));
    assert_eq!(server.files[0].1, "SPENDALL 140 D#m @tof.mp3");
}

#[test]
fn stems_go_up_only_when_asked_and_their_zip_is_temporary() {
    let world = world();
    let attempt = &world.desk.attempt;
    std::fs::remove_file(attempt.join("master.wav")).unwrap();
    for name in ["Master", "Current", "Kick", "808"] {
        std::fs::write(attempt.join(format!("master_{name}.wav")), name.repeat(900)).unwrap();
    }
    let id = world.queue("SPENDALL 140", true, library());
    let job = world.export(&id);
    let kinds: Vec<_> = job.parts.iter().map(|part| part.kind).collect();
    assert_eq!(kinds, [PartKind::Mp3, PartKind::Wav, PartKind::Stems]);
    let zip = std::fs::read(&job.parts[2].path).unwrap();
    let has = |name: &str| zip.windows(name.len()).any(|part| part == name.as_bytes());
    assert!(has("Kick.wav") && has("808.wav"));
    assert!(!has("Master.wav") && !has("Current.wav"));
    // a lost ZIP is built again, byte for byte
    std::fs::remove_file(&job.parts[2].path).unwrap();
    world.confirm(&id, None).unwrap();
    assert_eq!(world.send(&id).state, State::Done);
    assert!(!job.parts[2].path.exists());
    assert!(world
        .server()
        .log
        .iter()
        .any(|(_, body)| body["stemsFileId"] == 3));
}

#[test]
fn a_beat_that_was_on_1ce_gets_the_stems_or_says_why_not() {
    for (destination, other_stems) in [(library(), false), (pack(), false), (library(), true)] {
        let world = world();
        let attempt = &world.desk.attempt;
        // the audio went up before, without the stems of this export
        let first = world.confirmed(library());
        assert_eq!(world.send(&first).state, State::Done);
        assert!(world.server().stems.is_empty());
        if other_stems {
            world.server().stems.insert(1, 99);
        }
        for name in ["Master", "Kick"] {
            std::fs::write(attempt.join(format!("master_{name}.wav")), name.repeat(900)).unwrap();
        }
        let id = world.queue("SPENDALL 140 @tof", true, destination);
        assert_eq!(world.export(&id).parts.len(), 3);
        world.confirm(&id, None).unwrap();
        // 1CE gets the stems, but its answer is lost: the next try asks again and changes nothing
        world.server().lost.push("stems-binding");
        let job = world.send(&id);
        assert_eq!((job.state, job.stems_left), (State::Waiting, true));
        world.retry(&id, None).unwrap();
        let job = world.send(&id);
        assert_eq!((job.state, job.stems_left), (State::Done, false));
        let kept = job.message.contains(crate::fl_send::cloud::KEPT_STEMS);
        assert_eq!(kept, other_stems, "{}", job.message);
        let server = world.server();
        assert_eq!(server.stems.len(), 1);
        assert_eq!(server.stems[&1] == 99, other_stems);
        assert_eq!(server.beats.len(), 1);
    }
}

#[test]
fn pack_gets_the_beat_in_an_existing_or_a_new_pack() {
    let world = world();
    let id = world.confirmed(pack());
    let done = world.send(&id).view();
    assert_eq!(done["message"], "In the pack Winter loops");
    assert_eq!(
        done["result"]["pack"],
        json!({"id": PACK, "title": "Winter loops", "created": false, "tracks": 1})
    );
    // the same audio again goes into a new pack: the beat is reused, not repeated
    let id = world.confirmed(to(json!({"type": "pack", "newTitle": " Summer loops "})));
    assert_eq!(world.server().packs.len(), 1);
    let done = world.send(&id).view();
    assert_eq!(done["result"]["pack"]["title"], "Summer loops");
    assert_eq!(done["result"]["pack"]["created"], true);
    assert_eq!(done["result"]["beatReused"], true);
    let server = world.server();
    assert_eq!((server.packs.len(), server.beats.len()), (2, 1));
    assert_eq!(server.files.len(), 2);
}

#[test]
fn lost_answers_never_repeat_a_file_beat_pack_link_or_draft() {
    let world = world();
    world.server().lost = vec!["init", "/put/2", "complete", "packs", "audio", "wav"];
    let id = world.confirmed(to(json!({"type": "pack", "newTitle": "Winter loops"})));
    let mut waits = 0;
    loop {
        let job = world.send(&id);
        if job.state == State::Done {
            assert!(!job.beat.unwrap().reused);
            break;
        }
        assert_eq!(job.state, State::Waiting, "{:?}", job.error);
        assert_eq!(job.view()["can"]["retry"], true);
        waits += 1;
        assert!(waits < 9);
        world.retry(&id, None).unwrap();
    }
    assert!(world.server().lost.is_empty());
    let server = world.server();
    assert_eq!(server.beats.len(), 1);
    assert_eq!(server.packs.len(), 2);
    assert_eq!(
        server.packs[server.packs.keys().find(|id| *id != PACK).unwrap()].1,
        [0]
    );
    assert_eq!(server.files.iter().filter(|file| file.3).count(), 2);
    drop(server);

    let id = world.confirmed(pitch());
    world.desk.studio.lock().unwrap().lost_link = true;
    assert_eq!(world.send(&id).state, State::Waiting);
    world.retry(&id, None).unwrap();
    let done = world.send(&id).view();
    assert_eq!(done["message"], "Draft ready for Pitch. Nothing was sent.");
    assert_eq!(done["result"]["pitch"]["contact"], PERSON);
    assert_eq!(world.desk.studio.lock().unwrap().drafts.len(), 1);
}

#[test]
fn without_internet_the_job_waits_and_survives_a_restart() {
    let world = world();
    let id = world.confirmed(library());
    world.server().offline = true;
    let job = world.send(&id);
    assert_eq!(
        (job.state, job.message.as_str()),
        (State::Waiting, cloud::OFFLINE)
    );
    assert!(job.retry_at.unwrap() > job::now() + 20);
    // not yet: the pause is respected
    assert_eq!(world.send(&id).state, State::Waiting);
    assert_eq!(world.shared.get(&id).unwrap().attempts, 1);

    let folder = world.folder.path().join("fl-sends");
    let again = Shared::default();
    again.load(folder).unwrap();
    assert_eq!(again.get(&id).unwrap().state, State::Waiting);
    again.change(&id, |job| job.retry(None)).unwrap();
    world.server().offline = false;
    send::one(&again, &world.desk, &world.client, &id);
    assert_eq!(again.get(&id).unwrap().state, State::Done);
    assert_eq!(world.server().beats.len(), 1);
}

#[test]
fn a_send_of_an_app_that_just_opened_waits_only_a_moment_for_the_studio() {
    let world = world();
    world.desk.studio.lock().unwrap().starting = true;
    let id = world.confirmed(library());
    for _ in 0..3 {
        let job = world.send(&id);
        assert_eq!((job.state, job.message.as_str()), (State::Waiting, STUDIO));
        let wait = job.retry_at.unwrap() - job::now();
        assert!((3..=5).contains(&wait), "waits {wait} s");
        world.retry(&id, None).unwrap();
    }
    world.desk.studio.lock().unwrap().starting = false;
    assert_eq!(world.send(&id).state, State::Done);
    assert_eq!(world.server().beats.len(), 1);
}

#[test]
fn a_refused_sign_in_is_renewed_once_and_then_needs_ygor() {
    let world = world();
    let bearer = |number: usize| format!("Bearer {TOKEN}-{number}");
    world.server().refused_tokens.insert(bearer(0));
    let id = world.confirmed(library());
    assert_eq!(world.send(&id).state, State::Done);
    assert_eq!(world.desk.studio.lock().unwrap().renewed, 1);

    std::fs::write(world.desk.attempt.join("master.mp3"), "another beat").unwrap();
    world
        .server()
        .refused_tokens
        .extend([bearer(1), bearer(2), bearer(3)]);
    let id = world.confirmed(library());
    let job = world.send(&id);
    assert_eq!(job.state, State::Failed);
    assert_eq!(job.error.as_deref(), Some(SIGN_IN_AGAIN));

    world.desk.studio.lock().unwrap().signed_out = true;
    world.retry(&id, None).unwrap();
    assert_eq!(world.send(&id).error.as_deref(), Some(SIGN_IN));
    assert_eq!(world.server().beats.len(), 1);
}

#[test]
fn full_storage_and_changed_files_stop_with_the_reason() {
    let world = world();
    let id = world.confirmed(library());
    world.server().quota = true;
    let job = world.send(&id);
    assert_eq!(job.state, State::Failed);
    assert!(job.error.unwrap().starts_with("Your 1CE storage is full"));
    world.server().quota = false;
    std::fs::write(world.desk.attempt.join("master.wav"), "other bytes").unwrap();
    world.retry(&id, None).unwrap();
    let job = world.send(&id);
    assert!(job.error.unwrap().contains("not on this PC anymore"));
    assert!(world.server().beats.is_empty());
}

#[test]
fn a_deleted_pack_or_an_archived_person_asks_for_another_destination() {
    let world = world();
    let id = world.confirmed(pack());
    world.server().packs.clear();
    let job = world.send(&id);
    assert_eq!(job.state, State::Failed);
    assert_eq!(job.view()["can"]["changeDestination"], true);
    world.desk.studio.lock().unwrap().archived = true;
    world.retry(&id, Some(pitch())).unwrap();
    let job = world.send(&id);
    assert_eq!(job.error.as_deref(), Some("This contact is archived."));
    assert_eq!(job.view()["can"]["changeDestination"], true);
    assert!(world.server().beats.is_empty());
    world.retry(&id, Some(library())).unwrap();
    assert_eq!(world.send(&id).state, State::Done);
    // the files went up only once in all three tries
    assert_eq!(world.count("PUT "), 2);
}

#[test]
fn another_account_starts_over_or_stops() {
    let world = world();
    let id = world.confirmed(pack());
    world.server().packs.clear();
    world.send(&id);
    world.desk.studio.lock().unwrap().account = "two".into();
    world.retry(&id, Some(library())).unwrap();
    world.server().lost = vec!["wav"];
    let job = world.send(&id);
    assert_eq!((job.state, job.beat.is_some()), (State::Waiting, true));
    assert_eq!(job.account.as_deref(), Some("two"));
    world.desk.studio.lock().unwrap().account = "three".into();
    world.retry(&id, None).unwrap();
    assert!(world
        .send(&id)
        .error
        .unwrap()
        .contains("another 1CE account"));
}

#[test]
fn cancel_keeps_the_files_and_goes_back_to_the_check() {
    let world = world();
    let id = world.confirmed(library());
    let job = world.shared.change(&id, Job::cancel).unwrap();
    assert_eq!(job.view()["message"], "Files are still on this PC");
    assert_eq!(world.send(&id).state, State::Cancelled);
    assert!(world.server().log.is_empty());
    let job = world.retry(&id, None).unwrap();
    assert_eq!((job.state, job.confirmed), (State::Review, false));
    world.shared.change(&id, Job::cancel).unwrap();
    world.shared.remove(&id).unwrap();
    assert!(world.shared.get(&id).is_err());
    assert!(world.desk.attempt.join("master.mp3").exists());

    // cancelled while FL renders
    *world.desk.ending.lock().unwrap() = ("rendering", "");
    let id = world.queue("OTHER 140", false, library());
    std::thread::scope(|scope| {
        let export = scope.spawn(|| world.export(&id));
        while world.shared.get(&id).unwrap().view()["message"] != "Rendering in FL Studio" {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let job = world.shared.change(&id, Job::cancel).unwrap().view();
        assert_eq!(job["state"], "exporting");
        assert_eq!(job["can"]["cancel"], false);
        assert_eq!(export.join().unwrap().state, State::Cancelled);
    });
}

#[test]
fn an_unknown_key_is_chosen_in_the_check_and_finishes_the_local_files() {
    let world = world();
    *world.desk.ending.lock().unwrap() = ("delivery_failed", "Key inconclusive; choose a scale");
    *world.desk.delivery.lock().unwrap() = None;
    let id = world.queue("SPENDALL 140", false, library());
    let review = world.export(&id).view();
    assert_eq!(review["review"]["keyFrom"], "none");
    assert_eq!(review["review"]["key"], Value::Null);
    assert_eq!(review["review"]["title"], Value::Null);
    let no_mode = Key {
        root: "E".into(),
        mode: None,
    };
    let refused = world
        .shared
        .change(&id, |job| job.confirm("X".into(), 140., no_mode, None));
    assert!(refused.unwrap_err().starts_with("Choose the key"));
    world.confirm(&id, None).unwrap();
    *world.desk.busy.lock().unwrap() = true;
    let job = world.send(&id);
    assert_eq!((job.state, job.message.as_str()), (State::Waiting, TURN));
    *world.desk.busy.lock().unwrap() = false;
    world.retry(&id, None).unwrap();
    assert_eq!(world.send(&id).state, State::Done);
    let delivered = world.desk.delivery.lock().unwrap().clone();
    assert_eq!(delivered, Some((key("D#", "minor", ""), true)));
}

#[test]
fn a_beat_with_missing_sounds_waits_for_ygor_with_their_names() {
    let world = world();
    std::fs::write(
        world.desk.attempt.join("process-result.json"),
        r#"{"incomplete":true,"missing":{"plugins":["Clarity"],"samples":["KICK - LOUD @MAKER.wav"],"more":0}}"#,
    )
    .unwrap();
    *world.desk.ending.lock().unwrap() = ("incomplete", "");
    *world.desk.delivery.lock().unwrap() = None;
    let id = world.queue("SPENDALL 140 F#m @tof", false, library());
    let review = world.export(&id).view();
    assert_eq!(review["state"], "review", "{review}");
    let message = review["message"].as_str().unwrap();
    assert!(
        message.contains("could not open Clarity and did not find KICK - LOUD @MAKER.wav"),
        "{message}"
    );
    assert!(message.contains("Upload it only if the beat is right as it is"));
    assert_eq!(review["missing"]["plugins"], json!(["Clarity"]));
    assert_eq!(review["review"]["key"], json!({"root": "F#", "mode": "minor"}));
    // nothing is named on this PC nor on 1CE before the click
    assert!(world.desk.delivery.lock().unwrap().is_none());
    assert!(!world.shared.get(&id).unwrap().delivered);
    assert_eq!(world.send(&id).state, State::Review);
    assert!(world.server().log.is_empty());
    world.confirm(&id, None).unwrap();
    assert_eq!(world.send(&id).state, State::Done);
    assert!(world.desk.delivery.lock().unwrap().is_some());
}

#[test]
fn a_cut_export_goes_on_from_its_audio_instead_of_a_second_render() {
    let world = world();
    *world.desk.ending.lock().unwrap() = ("delivery_failed", "Disk full at D:\\Beats\\x");
    *world.desk.delivery.lock().unwrap() = Some((key("Eb", "minor", "title"), false));
    let id = world.queue("SPENDALL 140 Ebm", false, library());
    let job = world.export(&id);
    assert_eq!(job.state, State::Failed);
    assert!(!job.error.as_deref().unwrap().contains("Beats"));
    world.retry(&id, None).unwrap();
    let job = world.export(&id);
    assert_eq!(job.state, State::Review);
    let details = job.details.unwrap();
    assert_eq!(details.key, Some(chosen_key("D#", "minor")));
    assert_eq!(details.key_from, KeyFrom::Title);
    assert!(job.delivered);
    assert_eq!(*world.desk.exports.lock().unwrap(), 1);

    // closed in the middle of the render: nothing to go on from
    let id = world.queue("OTHER 140", false, library());
    let started = |job: &mut Job| {
        job.enter(State::Exporting, "");
        Ok::<_, String>(())
    };
    world.shared.change(&id, started).unwrap();
    let again = Shared::default();
    again.load(world.folder.path().join("fl-sends")).unwrap();
    let job = again.get(&id).unwrap().view();
    assert_eq!(job["state"], "failed");
    assert_eq!(job["can"]["retry"], true);
}

#[test]
fn a_busy_app_keeps_the_job_in_line_and_a_project_goes_once() {
    let world = world();
    *world.desk.busy.lock().unwrap() = true;
    let id = world.queue("SPENDALL 140", false, library());
    assert!(!export::one(&world.shared, &world.desk, &id));
    let job = world.shared.get(&id).unwrap();
    assert_eq!((job.state, job.message.as_str()), (State::Queued, TURN));
    let again = Job {
        id: job::uuid().unwrap(),
        ..job
    };
    assert!(world
        .shared
        .add(again)
        .unwrap_err()
        .error
        .contains("already on its way"));
    assert!(world.shared.remove(&id).is_err());
}

#[test]
fn the_check_uses_the_typed_values_as_they_are() {
    let details = |name: &str, bpm: f64, key: Key| Details {
        name: name.into(),
        bpm: Some(bpm),
        key: Some(key),
        key_from: KeyFrom::Detected,
        producer: Some("@tof".into()),
    };
    let title = |details: Details| details.title(crate::naming::DEFAULT_TEMPLATE);
    assert_eq!(
        title(details(
            "140 Nights / A Minor Thing",
            92.5,
            chosen_key("Bb", "major")
        ))
        .unwrap(),
        "140 Nights / A Minor Thing 92.5 A#maj @tof"
    );
    let good = || chosen_key("C", "minor");
    for bad in [
        details(" ", 140., good()),
        details(&"x".repeat(121), 140., good()),
        details("two\nlines", 140., good()),
        details("x", 29.9, good()),
        details("x", f64::NAN, good()),
        details("x", 140., chosen_key("H", "minor")),
        details("x", 140., chosen_key("C", "dorian")),
    ] {
        assert!(title(bad.clone()).is_err(), "{bad:?}");
    }
    for bad in [
        json!({"type": "pack"}),
        json!({"type": "pack", "packId": "x"}),
        json!({"type": "pack", "newTitle": "  "}),
        json!({"type": "pack", "packId": PACK, "newTitle": "both"}),
        json!({"type": "pitch", "contact": "../../etc"}),
    ] {
        let bad: Destination = serde_json::from_value(bad).unwrap();
        assert!(bad.clone().checked().is_err(), "{bad:?}");
    }
}
