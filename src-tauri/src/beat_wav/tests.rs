//! The whole flow against a stand-in 1CE on this computer: no FL Studio, no internet, no account.
use super::{
    compare::tests::{mix, song},
    *,
};
use crate::{
    render::ExportConfig,
    stand_in::{self, Answer},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    sync::{atomic::Ordering, Mutex, MutexGuard},
};

const PACK: &str = "11111111-1111-4111-8111-111111111111";
const BEAT: &str = "22222222-2222-4222-8222-000000000000";
const TITLE: &str = "night drive 140 a# @tof";

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn beat_id(index: usize) -> String {
    format!("22222222-2222-4222-8222-{index:012}")
}

struct File {
    name: String,
    sha: String,
    bytes: Vec<u8>,
    ready: bool,
}
#[derive(Clone, Default)]
struct Row {
    title: String,
    audio: usize,
    wav: Option<usize>,
    stems: Option<usize>,
    published: bool,
    deleted: bool,
}
#[derive(Default)]
struct Server {
    offline: bool,
    /// Routes that do their work but whose answer never arrives, once each.
    lost: Vec<&'static str>,
    log: Vec<String>,
    files: Vec<File>,
    beats: Vec<Row>,
}
fn error(status: u16, error: &str) -> (u16, Value) {
    (status, json!({ "error": error }))
}
impl Server {
    fn file(&mut self, name: &str, bytes: Vec<u8>) -> usize {
        self.files.push(File {
            name: name.into(),
            sha: sha(&bytes),
            bytes,
            ready: true,
        });
        self.files.len()
    }
    fn beat(&mut self, title: &str, audio: Vec<u8>) -> String {
        let audio = self.file(&format!("{title}.mp3"), audio);
        self.beats.push(Row {
            title: title.into(),
            audio,
            ..Row::default()
        });
        beat_id(self.beats.len() - 1)
    }
    fn row(&self, index: usize) -> Value {
        let beat = &self.beats[index];
        let audio = &self.files[beat.audio - 1];
        json!({
            "id": beat_id(index), "title": beat.title, "track_type": "beat",
            // numbers arrive as text from this database
            "audio_file_id": beat.audio.to_string(), "stems_file_id": beat.stems,
            "wav_file_id": beat.wav, "wav_size": beat.wav.map(|wav| self.files[wav - 1].bytes.len()),
            "audio_name": audio.name, "audio_size": audio.bytes.len(),
        })
    }
    fn rows(&self) -> Vec<Value> {
        let kept = |index: &usize| !self.beats[*index].deleted;
        let all = (0..self.beats.len()).filter(kept);
        all.map(|index| self.row(index)).collect()
    }
    fn find(&self, id: &str) -> Option<usize> {
        let index: usize = id.rsplit('-').next()?.parse().ok()?;
        self.beats.get(index).filter(|beat| !beat.deleted)?;
        Some(index)
    }
    fn ready(&self, id: &Value) -> Option<usize> {
        let id = cloud::id(Some(id))? as usize;
        self.files.get(id - 1)?.ready.then_some(id)
    }

    fn answer(&mut self, request: &stand_in::Request, origin: &str) -> (u16, Value) {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let path = request.path.trim_start_matches("/api/library/");
        let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
        match (request.method.as_str(), parts.as_slice()) {
            ("PUT", ["put", id]) => {
                let file = &mut self.files[id.parse::<usize>().unwrap() - 1];
                assert_eq!(file.sha, sha(&request.body));
                file.bytes = request.body.clone();
                (200, json!({}))
            }
            ("GET", ["files", "items"]) => {
                let packs = json!([{"id": PACK, "title": "NIGHTS", "track_count": 2}]);
                (200, json!({"beats": self.rows(), "packs": packs}))
            }
            ("GET", ["files", "pack-tracks", PACK]) => (200, json!({"beats": self.rows()})),
            ("GET", ["files", "beat", id]) => match self.find(id) {
                Some(index) => (200, json!({"beat": self.row(index)})),
                None => error(404, "Beat not found"),
            },
            (method, ["projects", "beat", id, "stems-binding"]) => {
                let index = self.find(id).filter(|at| !self.beats[*at].published);
                let Some(index) = index else {
                    return error(404, "Private beat not found");
                };
                let audio = self.beats[index].audio;
                let print = self.files[audio - 1].sha.clone();
                if method == "GET" {
                    let binding = json!({"beatId": id, "audioFileId": audio.to_string(), "audioSha256": print});
                    return (200, binding);
                }
                if body["audioFileId"] != audio.to_string() || body["audioSha256"] != print {
                    return error(409, "Beat audio no longer matches the approved binding");
                }
                let Some(stems) = self.ready(&body["stemsFileId"]) else {
                    return error(400, "Stems must be a ready ZIP owned by you");
                };
                assert_eq!(body["stemsSha256"], self.files[stems - 1].sha);
                assert!(self.files[stems - 1].name.ends_with(" stems.zip"));
                if self.beats[index].stems.is_some_and(|kept| kept != stems) {
                    return error(409, "This beat already has stems; existing stems were kept");
                }
                self.beats[index].stems = Some(stems);
                (200, json!({"beatId": id}))
            }
            ("POST", ["files", "init"]) => {
                let sha = body["sha256"].as_str().unwrap();
                let same = |file: &File| file.sha == sha && file.ready;
                if let Some(at) = self.files.iter().position(same) {
                    return (200, json!({"id": at + 1, "reused": true}));
                }
                self.files.push(File {
                    name: body["name"].as_str().unwrap().into(),
                    sha: sha.into(),
                    bytes: Vec::new(),
                    ready: false,
                });
                let id = self.files.len();
                let url = format!("{origin}/put/{id}");
                (201, json!({"id": id, "uploadUrl": url}))
            }
            ("POST", ["files", id, "complete"]) => {
                let file = &mut self.files[id.parse::<usize>().unwrap() - 1];
                if file.bytes.is_empty() {
                    return error(409, "Upload not found in storage");
                }
                file.ready = true;
                (200, json!({ "id": id }))
            }
            ("POST", ["files", audio, "wav"]) => {
                let audio: usize = audio.parse().unwrap();
                let Some(wav) = self.ready(&body["wavFileId"]) else {
                    return error(400, "WAV must be owned by you and ready");
                };
                let beat = self.beats.iter_mut().find(|beat| beat.audio == audio);
                match beat {
                    None => error(404, "Beat not found"),
                    Some(beat) if beat.wav.is_some_and(|kept| kept != wav) => {
                        error(409, "This beat already has a different WAV")
                    }
                    Some(beat) => {
                        beat.wav = Some(wav);
                        (200, json!({"attached": true}))
                    }
                }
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
        let line = format!("{} {}", request.method, request.path);
        server.log.push(line);
        if let Some(id) = request.path.strip_prefix("/api/library/files/audio/") {
            let bytes = server.files[id.parse::<usize>().unwrap() - 1].bytes.clone();
            let total = bytes.len();
            return Some(match request.range.as_str() {
                "bytes=0-3" => Answer {
                    status: 206,
                    head: format!("content-range: bytes 0-3/{total}\r\n"),
                    body: bytes[..4].to_vec(),
                },
                _ => Answer {
                    status: 200,
                    head: String::new(),
                    body: bytes,
                },
            });
        }
        let (status, answer) = server.answer(request, own);
        let lost = |route: &&str| request.path.ends_with(*route);
        if let Some(index) = server.lost.iter().position(lost) {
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

/// The app around the two workers, without FL Studio.
struct Fl {
    /// What the project sounds like.
    song: Vec<u8>,
    tracks: Vec<&'static str>,
    error: Option<&'static str>,
    /// A plugin of the project is not on this PC.
    incomplete: bool,
    /// The render goes on until somebody stops it.
    endless: bool,
    renders: Vec<bool>,
    busy: bool,
    missing: bool,
    free: u64,
    account: &'static str,
}
struct Desk {
    origin: String,
    folder: PathBuf,
    fl: Mutex<Fl>,
    /// Render with the FL Studio of this PC.
    real: Option<ExportConfig>,
}
impl Desk {
    fn fl(&self) -> MutexGuard<'_, Fl> {
        self.fl.lock().unwrap()
    }
}
impl SignIn for Desk {
    fn access(&self, _: Option<&str>) -> Result<StudioAccess, String> {
        Ok(StudioAccess {
            token: "dsk_test".into(),
            api: self.origin.clone(),
            account: self.fl().account.into(),
        })
    }
    fn signed_url(&self) -> fn(&str) -> Result<Url, String> {
        |url| Url::parse(url).map_err(|error| error.to_string())
    }
}
impl Outside for Desk {
    fn busy(&self) -> bool {
        self.fl().busy
    }
    fn fl_ready(&self) -> Result<(), String> {
        if self.fl().missing {
            return Err(private::NO_FL.into());
        }
        Ok(())
    }
    fn render(
        &self,
        project: &Path,
        stems: bool,
        stop: &AtomicBool,
        on_stage: &dyn Fn(&str),
    ) -> Result<PathBuf, String> {
        assert!(project.is_file());
        on_stage("rendering");
        self.fl().renders.push(stems);
        if let Some(config) = &self.real {
            let exports = ExportState::default();
            return private::render(config, &exports, project, stems, stop, on_stage);
        }
        while self.fl().endless && !stop.load(Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        if stop.load(Ordering::Acquire) {
            return Err("Cancelled by you".into());
        }
        let fl = self.fl();
        if let Some(error) = fl.error {
            return Err(error.into());
        }
        if stems && fl.tracks.is_empty() {
            return Err(format!("{}: only a master", private::NO_STEMS));
        }
        let attempt = self.folder.join(format!("attempt-{}", fl.renders.len()));
        fs::create_dir(&attempt).unwrap();
        if stems {
            fs::write(attempt.join("master_Master.wav"), &fl.song).unwrap();
            for track in &fl.tracks {
                let file = attempt.join(format!("master_{track}.wav"));
                fs::write(file, track.repeat(500)).unwrap();
            }
        } else {
            fs::write(attempt.join("master.wav"), &fl.song).unwrap();
        }
        let missing = fl.incomplete.then(|| json!({"plugins": ["Clarity"]}));
        let result = json!({"incomplete": fl.incomplete, "missing": missing}).to_string();
        fs::write(attempt.join("process-result.json"), result).unwrap();
        Ok(attempt)
    }
    fn audio(&self, attempt: &Path) -> Result<Vec<AttemptAudio>, String> {
        if self.real.is_some() {
            return finalize::attempt_audio(attempt);
        }
        let files = fs::read_dir(attempt).unwrap().flatten();
        let files = files.filter(|file| file.path().extension().unwrap() == "wav");
        let read = files.map(|file| {
            let bytes = fs::read(file.path()).unwrap();
            AttemptAudio {
                file: file.file_name().into_string().unwrap(),
                sha256: sha(&bytes),
                bytes: bytes.len() as u64,
            }
        });
        Ok(read.collect())
    }
    fn forget(&self, attempt: &Path) {
        if self.real.is_some() {
            private::remove(attempt);
        } else {
            fs::remove_dir_all(attempt).unwrap();
        }
        assert!(!attempt.exists());
    }
    fn free(&self) -> Option<u64> {
        Some(self.fl().free)
    }
    fn wavs(&self) -> Result<Wavs, Refused> {
        Ok(Wavs(self.folder.join("wavs")))
    }
    fn projects(&self) -> Result<Vec<PathBuf>, Fail> {
        let all = fs::read_dir(self.folder.join("projects")).unwrap();
        let mut all: Vec<_> = all.map(|entry| entry.unwrap().path()).collect();
        all.sort();
        Ok(all)
    }
}

struct World {
    shared: Shared,
    desk: Desk,
    server: Arc<Mutex<Server>>,
    client: reqwest::Client,
    folder: tempfile::TempDir,
}
/// One beat on 1CE that has only its MP3, and its project on this PC.
fn world() -> World {
    let folder = tempfile::tempdir().unwrap();
    let shared = Shared::default();
    shared.load(folder.path().join("beat-wavs")).unwrap();
    let mut state = Server::default();
    assert_eq!(state.beat(TITLE, song(1)), BEAT);
    let server = Arc::new(Mutex::new(state));
    let desk = Desk {
        origin: serve(server.clone()),
        folder: folder.path().into(),
        fl: Mutex::new(Fl {
            song: mix(1),
            tracks: vec!["Kick", "808", "Current"],
            error: None,
            incomplete: false,
            endless: false,
            renders: Vec::new(),
            busy: false,
            missing: false,
            free: u64::MAX,
            account: "one",
        }),
        real: None,
    };
    let world = World {
        shared,
        desk,
        server,
        client: crate::desktop_upload::client().unwrap(),
        folder,
    };
    world.project(TITLE);
    world
}
impl World {
    fn project(&self, title: &str) -> PathBuf {
        let folder = self.folder.path().join("projects").join(title);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(format!("{title}.flp")), b"FLhd").unwrap();
        folder
    }
    fn item(&self, beat: &str, title: &str) -> Item {
        let folder = self.folder.path().join("projects").join(title);
        Item {
            beat_id: beat.into(),
            folder: folder.to_string_lossy().into_owned(),
            expected_file: format!("{title}.flp"),
        }
    }
    fn start(&self, stems: bool) -> String {
        let items = vec![self.item(BEAT, TITLE)];
        let started = begin(&self.shared, &self.desk, items, stems).unwrap();
        assert_eq!(started["refused"], json!([]));
        started["jobs"][0]["id"].as_str().unwrap().into()
    }
    fn make(&self, id: &str) -> Job {
        assert!(make::one(&self.shared, &self.desk, &self.client, id));
        self.shared.get(id).unwrap()
    }
    fn add(&self, id: &str) -> Job {
        add::one(&self.shared, &self.desk, &self.client, id);
        self.shared.get(id).unwrap()
    }
    fn retry(&self, id: &str) -> Job {
        self.shared.change(id, |job| job.retry(None)).unwrap()
    }
    fn server(&self) -> MutexGuard<'_, Server> {
        self.server.lock().unwrap()
    }
    fn count(&self, route: &str) -> usize {
        let server = self.server();
        server
            .log
            .iter()
            .filter(|line| line.contains(route))
            .count()
    }
    /// The temporary files that jobs left on this PC.
    fn work(&self) -> usize {
        let work = fs::read_dir(self.folder.path().join("beat-wavs/work"));
        work.map_or(0, |files| files.count())
    }
}

#[test]
fn a_beat_that_was_only_mp3_gets_its_wav_and_stems() {
    let world = world();
    let id = world.start(true);
    let queued = world.shared.get(&id).unwrap().view();
    assert_eq!(queued["state"], "queued");
    assert_eq!(queued["wants"], json!(["wav", "stems"]));
    assert_eq!(queued["beat"], json!({"id": BEAT, "title": TITLE}));

    let made = world.make(&id).view();
    assert_eq!(made["state"], "uploading", "{made}");
    assert_eq!(made["check"]["same"], true);
    // nothing went up before the comparison, and the render left nothing behind
    assert_eq!(world.count("POST"), 0);
    assert!(!world.folder.path().join("attempt-1").exists());

    let done = world.add(&id).view();
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["message"], "WAV and stems added to the beat.");
    assert_eq!(done["result"]["wav"], true);
    assert_eq!(done["result"]["stems"], true);
    let file = PathBuf::from(done["result"]["file"].as_str().unwrap());
    assert!(file.ends_with(format!("{TITLE}.wav")));
    assert_eq!(fs::read(&file).unwrap(), mix(1));
    assert_eq!(done["result"]["size"], mix(1).len());
    assert_eq!(world.work(), 0);

    let server = world.server();
    let beat = &server.beats[0];
    let wav = &server.files[beat.wav.unwrap() - 1];
    assert_eq!(wav.name, format!("{TITLE}.wav"));
    assert_eq!(wav.bytes, mix(1));
    let stems = &server.files[beat.stems.unwrap() - 1];
    assert_eq!(stems.name, format!("{TITLE} stems.zip"));
    let has = |name: &str| {
        let mut parts = stems.bytes.windows(name.len());
        parts.any(|part| part == name.as_bytes())
    };
    assert!(has("Kick.wav") && has("808.wav"));
    assert!(!has("Master.wav") && !has("Current.wav"));
    drop(server);

    // the beat has everything now
    let items = vec![world.item(BEAT, TITLE)];
    let again = begin(&world.shared, &world.desk, items, true).unwrap();
    assert_eq!(again["refused"][0]["code"], "nothing_needed");
    world.shared.remove(&id).unwrap();
    assert!(file.exists());
}

#[test]
fn another_song_never_goes_up_by_itself() {
    let world = world();
    world.desk.fl().song = mix(2);
    let id = world.start(true);
    let review = world.make(&id).view();
    assert_eq!(review["state"], "review", "{review}");
    assert_eq!(review["code"], "different_audio");
    assert_eq!(review["check"]["same"], false);
    assert_eq!(review["can"]["use"], true);
    assert_eq!(review["can"]["project"], true);
    // the uploader does not take it
    assert_eq!(world.add(&id).state, State::Review);
    assert_eq!(world.count("POST"), 0);
    assert!(world.desk.wavs().unwrap().find(BEAT).is_none());

    // the right project: render and compare again
    world.project("night drive v2");
    let folder = world.folder.path().join("projects/night drive v2");
    let project = chosen(&folder.to_string_lossy(), None).unwrap();
    let choose = |job: &mut Job| job.retry(Some(project));
    world.shared.change(&id, choose).unwrap();
    world.desk.fl().song = mix(1);
    assert_eq!(world.make(&id).state, State::Uploading);
    assert_eq!(world.desk.fl().renders, [true, true]);
    assert_eq!(world.add(&id).state, State::Done);
}

#[test]
fn a_project_without_one_of_its_plugins_waits_for_a_person() {
    let world = world();
    world.desk.fl().incomplete = true;
    let id = world.start(true);
    let review = world.make(&id).view();
    assert_eq!(review["state"], "review", "{review}");
    assert_eq!(review["code"], "project_incomplete");
    assert_eq!(review["missing"]["plugins"], json!(["Clarity"]));
    assert_eq!(
        review["message"],
        "FL Studio could not open Clarity. Nothing was uploaded."
    );
    // it sounds almost the same, and that is not enough
    assert_eq!(review["check"]["same"], true);
    assert_eq!(world.add(&id).state, State::Review);
    assert_eq!(world.count("POST"), 0);

    // the plugin is installed: the same project again
    world.desk.fl().incomplete = false;
    let again = |job: &mut Job| job.retry(Some(job.project.clone()));
    world.shared.change(&id, again).unwrap();
    assert_eq!(world.make(&id).state, State::Uploading);
    assert_eq!(world.add(&id).state, State::Done);
}

#[test]
fn a_person_can_accept_another_mix_or_drop_it() {
    let world = world();
    world.desk.fl().song = mix(2);
    let id = world.start(false);
    assert_eq!(world.make(&id).state, State::Review);
    let job = world.shared.change(&id, Job::cancel).unwrap();
    make::clean(&world.shared, &id);
    assert_eq!((job.state, world.work()), (State::Cancelled, 0));
    assert!(world.shared.change(&id, Job::accept).is_err());

    let id = world.start(false);
    assert_eq!(world.make(&id).state, State::Review);
    world.shared.change(&id, Job::accept).unwrap();
    assert_eq!(world.add(&id).state, State::Done);
    assert_eq!(world.server().files[1].bytes, mix(2));

    // 1CE has an audio that this app cannot read: the person decides too
    let other = world.server().beat("odd", b"not audio at all".to_vec());
    world.project("odd");
    let items = vec![world.item(&other, "odd")];
    let started = begin(&world.shared, &world.desk, items, false).unwrap();
    let id = started["jobs"][0]["id"].as_str().unwrap();
    let review = world.make(id).view();
    assert_eq!(
        (&review["state"], &review["check"]),
        (&json!("review"), &Value::Null)
    );
}

#[test]
fn what_1ce_already_has_stays() {
    let world = world();
    // no tracks in the mixer, a published beat, stems that came from somewhere else
    world.desk.fl().tracks.clear();
    let id = world.start(true);
    let job = world.make(&id);
    assert_eq!(job.state, State::Uploading, "{:?}", job.error);
    assert_eq!(world.desk.fl().renders, [true, false]);
    let done = world.add(&id).view();
    let message = "WAV added to the beat. FL Studio gave no stems for it.";
    assert_eq!(done["message"], message);
    assert_eq!(world.server().beats[0].stems, None);

    world.desk.fl().tracks = vec!["Kick"];
    let id = world.start(true);
    assert_eq!(world.shared.get(&id).unwrap().wants, [Want::Stems]);
    assert_eq!(world.make(&id).state, State::Uploading);
    let other = world.server().file("other stems.zip", b"PK other".to_vec());
    world.server().beats[0].stems = Some(other);
    let done = world.add(&id).view();
    assert_eq!(done["state"], "done", "{done}");
    assert!(done["message"].as_str().unwrap().ends_with(crate::fl_send::cloud::KEPT_STEMS));
    assert_eq!(done["result"]["file"], Value::Null);
    assert_eq!(world.server().beats[0].stems, Some(other));

    // published while the job waited
    world.server().beats[0] = Row {
        title: TITLE.into(),
        audio: 1,
        ..Row::default()
    };
    let id = world.start(true);
    world.server().beats[0].published = true;
    assert_eq!(world.make(&id).state, State::Uploading);
    assert_eq!(world.desk.fl().renders.last(), Some(&false));
    let done = world.add(&id).view();
    assert!(done["message"].as_str().unwrap().contains(crate::fl_send::cloud::PUBLISHED));
    assert!(world.server().beats[0].wav.is_some());
}

#[test]
fn a_file_over_the_limit_of_1ce_stays_here() {
    let world = world();
    let id = world.start(true);
    world.make(&id);
    let large = |job: &mut Job| {
        job.parts[0].size = crate::fl_send::export::WAV_LIMIT + 1;
        Ok::<_, Refused>(())
    };
    world.shared.change(&id, large).unwrap();
    let done = world.add(&id).view();
    assert_eq!(done["result"]["wav"], false, "{done}");
    assert_eq!(done["result"]["stems"], true);
    assert!(done["message"].as_str().unwrap().contains("over 150 MB"));
    assert!(Path::new(done["result"]["file"].as_str().unwrap()).is_file());
    assert_eq!(world.server().beats[0].wav, None);
}

#[test]
fn lost_answers_never_repeat_a_render_or_a_file() {
    let world = world();
    let id = world.start(true);
    world.server().lost = vec!["init", "/put/3", "complete", "wav", "stems-binding"];
    let mut waits = 0;
    let mut turn = |job: Job| {
        waits += usize::from(job.state == State::Waiting);
        assert!(waits < 9 && job.error.is_none(), "{:?}", job.error);
        if job.state == State::Waiting {
            world.retry(&id);
        }
        job.state
    };
    while turn(world.make(&id)) != State::Uploading {}
    while turn(world.add(&id)) != State::Done {}
    assert!(world.server().lost.is_empty());
    assert_eq!(world.desk.fl().renders, [true]);
    let server = world.server();
    assert_eq!(server.files.iter().filter(|file| file.ready).count(), 3);
    assert!(server.beats[0].wav.is_some() && server.beats[0].stems.is_some());
}

#[test]
fn without_internet_the_files_wait_and_survive_a_restart() {
    let world = world();
    let id = world.start(true);
    world.make(&id);
    world.server().offline = true;
    let job = world.add(&id);
    assert_eq!(job.state, State::Waiting);
    // the WAV is on this PC already
    assert!(world.desk.wavs().unwrap().find(BEAT).is_some());
    world.server().offline = false;

    let again = Shared::default();
    again.load(world.folder.path().join("beat-wavs")).unwrap();
    again.change(&id, |job| job.retry(None)).unwrap();
    // another account than the one that got the first files
    world.desk.fl().account = "two";
    add::one(&again, &world.desk, &world.client, &id);
    let job = again.get(&id).unwrap();
    assert_eq!(
        (job.state, world.work()),
        (State::Done, 0),
        "{:?}",
        job.error
    );
    assert_eq!(job.account.as_deref(), Some("two"));
    assert_eq!(world.desk.fl().renders, [true]);
}

#[test]
fn a_render_that_the_app_cut_waits_for_a_person() {
    let world = world();
    let id = world.start(true);
    let cut = |state: State| {
        world
            .shared
            .change(&id, |job| {
                job.enter(state, "");
                Ok::<_, Refused>(())
            })
            .unwrap();
        let again = Shared::default();
        again.load(world.folder.path().join("beat-wavs")).unwrap();
        again.get(&id).unwrap().view()
    };
    let job = cut(State::Exporting);
    assert_eq!(
        (&job["state"], &job["code"]),
        (&json!("failed"), &json!("interrupted"))
    );
    assert_eq!(job["can"]["retry"], true);
    assert_eq!(cut(State::Checking)["state"], "queued");
    assert_eq!(cut(State::Uploading)["state"], "uploading");
}

#[test]
fn a_new_audio_on_1ce_is_compared_again_without_a_render() {
    let world = world();
    let id = world.start(true);
    world.make(&id);
    let other = world.server().file("new.mp3", song(3));
    world.server().beats[0].audio = other;
    let job = world.add(&id);
    assert_eq!(job.code.as_deref(), Some("audio_changed"), "{job:?}");
    assert_eq!(world.server().beats[0].wav, None);
    world.retry(&id);
    assert_eq!(world.make(&id).state, State::Review);
    assert_eq!(world.desk.fl().renders, [true]);

    world.server().beats[0].deleted = true;
    world.shared.change(&id, Job::accept).unwrap();
    assert_eq!(world.add(&id).code.as_deref(), Some("beat_gone"));
}

#[test]
fn every_failed_export_says_why_and_can_start_again() {
    let world = world();
    let id = world.start(true);
    for (error, code) in [
        (private::NO_FL, "fl_missing"),
        ("Close FL Studio before export: C:\\x", "project_open"),
        (
            "FL Studio exited without producing the master WAV",
            "no_wav",
        ),
        ("Rendered WAV is silent", "export_failed"),
    ] {
        world.desk.fl().error = Some(error);
        let job = world.make(&id);
        assert_eq!(job.code.as_deref(), Some(code), "{:?}", job.error);
        assert_eq!(job.state, State::Failed);
        assert_eq!(world.count("POST"), 0);
        world.retry(&id);
    }
    // the slot was taken between the look and the render
    world.desk.fl().error = Some("Wait for the current export/delivery to finish");
    assert!(!make::one(&world.shared, &world.desk, &world.client, &id));
    assert_eq!(world.shared.get(&id).unwrap().state, State::Queued);
    world.desk.fl().error = None;

    world.desk.fl().busy = true;
    assert!(!make::one(&world.shared, &world.desk, &world.client, &id));
    let job = world.shared.get(&id).unwrap();
    assert_eq!(job.message, "Waiting for another export to finish");
    world.desk.fl().busy = false;

    world.desk.fl().free = 1 << 30;
    assert_eq!(world.make(&id).code.as_deref(), Some("disk"));
    world.desk.fl().free = u64::MAX;
    world.retry(&id);

    let project = world.folder.path().join("projects").join(TITLE);
    fs::remove_dir_all(&project).unwrap();
    let job = world.make(&id);
    assert_eq!(job.code.as_deref(), Some("project_missing"));
    assert_eq!(job.view()["can"]["project"], true);
    world.project(TITLE);
    world.retry(&id);
    world.make(&id);

    // somebody cleaned the working files
    fs::remove_dir_all(world.folder.path().join("beat-wavs/work")).unwrap();
    assert_eq!(world.add(&id).code.as_deref(), Some("file_gone"));
    world.retry(&id);
    assert_eq!(world.make(&id).state, State::Uploading);
    assert_eq!(world.add(&id).state, State::Done);
}

#[test]
fn cancel_stops_the_render_and_leaves_nothing() {
    let world = world();
    world.desk.fl().endless = true;
    let id = world.start(true);
    std::thread::scope(|scope| {
        let made = scope.spawn(|| world.make(&id));
        while world.shared.get(&id).unwrap().message != "Rendering in FL Studio" {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let job = world.shared.change(&id, Job::cancel).unwrap().view();
        assert_eq!(
            (&job["state"], &job["message"]),
            (&json!("exporting"), &json!("Stopping"))
        );
        assert_eq!(job["can"]["cancel"], false);
        assert_eq!(made.join().unwrap().state, State::Cancelled);
    });
    assert_eq!((world.count("POST"), world.work()), (0, 0));

    // while its files wait for the upload
    world.desk.fl().endless = false;
    let id = world.start(true);
    world.make(&id);
    world.shared.change(&id, Job::cancel).unwrap();
    assert_eq!(world.add(&id).state, State::Cancelled);
    assert_eq!((world.count("POST"), world.work()), (0, 0));
}

#[test]
fn renders_wait_when_many_files_wait_for_their_upload() {
    let world = world();
    let mut ids = Vec::new();
    for at in 0..4 {
        let title = format!("beat {at}");
        let beat = world.server().beat(&title, song(1));
        world.project(&title);
        let items = vec![world.item(&beat, &title)];
        let started = begin(&world.shared, &world.desk, items, false).unwrap();
        ids.push(started["jobs"][0]["id"].as_str().unwrap().to_owned());
    }
    for id in &ids[..3] {
        assert_eq!(world.make(id).state, State::Uploading);
    }
    assert!(!make::one(
        &world.shared,
        &world.desk,
        &world.client,
        &ids[3]
    ));
    let job = world.shared.get(&ids[3]).unwrap();
    assert_eq!(job.message, "Waiting for the uploads of other beats");
    assert_eq!(world.add(&ids[0]).state, State::Done);
    assert_eq!(world.make(&ids[3]).state, State::Uploading);
}

#[test]
fn scan_shows_what_each_beat_of_a_pack_needs() {
    let world = world();
    {
        let mut server = world.server();
        // the same audio is in a folder with another name
        server.beat("renamed on 1ce", song(5));
        server.beat("already a wav", song(6));
        server.files[2].name = "already a wav.wav".into();
        let full = server.beat("Full", song(7));
        server.beat("Published", song(8));
        let (wav, stems) = (server.file("w.wav", song(7)), server.file("s.zip", vec![1]));
        let at = server.find(&full).unwrap();
        server.beats[at].wav = Some(wav);
        server.beats[at].stems = Some(stems);
        server.beats[at + 1].published = true;
    }
    let old = world.project("old name");
    fs::write(old.join("bounce.mp3"), song(5)).unwrap();
    fs::write(old.join("other.mp3"), song(4)).unwrap();
    world.project("published @tof");
    let before = fs::metadata(old.join("bounce.mp3")).unwrap().modified();

    let id = world.start(true);
    let pack = || From::Pack(PACK.into());
    let seen = scan(&world.shared, &world.desk, pack()).unwrap();
    assert_eq!(seen["pack"], json!({"id": PACK, "title": "NIGHTS"}));
    let tracks = seen["tracks"].as_array().unwrap();
    let line = |track: &Value| {
        json!([
            track["audio"],
            track["hasWav"],
            track["hasStems"],
            track["needs"],
            track["match"]
        ])
    };
    let lines: Vec<_> = tracks.iter().map(line).collect();
    assert_eq!(
        lines,
        [
            json!(["mp3", false, false, ["wav", "stems"], "title"]),
            json!(["mp3", false, false, ["wav", "stems"], "audio"]),
            json!(["wav", false, false, ["stems"], "none"]),
            json!(["mp3", true, true, [], "none"]),
            json!(["mp3", false, false, ["wav"], "title"]),
        ]
    );
    assert_eq!(tracks[0]["jobId"], json!(id));
    assert_eq!(tracks[1]["project"]["expectedFile"], "old name.flp");
    assert_eq!(tracks[1]["onThisPc"], false);
    assert_eq!(tracks[3]["project"], Value::Null);
    let after = fs::metadata(old.join("bounce.mp3")).unwrap().modified();
    assert_eq!(before.unwrap(), after.unwrap());

    world.make(&id);
    world.add(&id);
    let gone = beat_id(77);
    let beats = From::Beats(vec![BEAT.into(), gone, "not an id".into()]);
    let seen = scan(&world.shared, &world.desk, beats).unwrap();
    assert_eq!(seen["pack"], Value::Null);
    let tracks = seen["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0]["onThisPc"], true);
    assert_eq!(
        (&tracks[0]["needs"], &tracks[0]["jobId"]),
        (&json!([]), &Value::Null)
    );
    assert_eq!(world.count("PUT"), 2);
    world.server().offline = true;
    let refused = scan(&world.shared, &world.desk, pack()).unwrap_err();
    assert_eq!(refused.code, "offline");
}

#[test]
fn start_refuses_one_beat_without_stopping_the_others() {
    let world = world();
    let mut moved = world.item(BEAT, TITLE);
    moved.expected_file = "other.flp".into();
    let items = vec![
        moved,
        world.item(&beat_id(77), TITLE),
        world.item(BEAT, "no such folder"),
        world.item(BEAT, TITLE),
        world.item(BEAT, TITLE),
    ];
    let started = begin(&world.shared, &world.desk, items.clone(), true).unwrap();
    assert_eq!(started["jobs"].as_array().unwrap().len(), 1);
    let refused = started["refused"].as_array().unwrap();
    let codes: Vec<_> = refused.iter().map(|why| &why["code"]).collect();
    let expected = [
        "project_missing",
        "beat_gone",
        "project_missing",
        "already_running",
    ];
    assert_eq!(codes, expected);
    world.desk.fl().missing = true;
    let refused = begin(&world.shared, &world.desk, items, true).unwrap_err();
    assert_eq!(refused.code, "fl_missing");
    assert!(world.desk.fl().renders.is_empty());
}

/// The files and folders under a folder, with what the hidden export must not change.
#[cfg(windows)]
fn listing(folder: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime, String)> {
    let mut list = Vec::new();
    for entry in fs::read_dir(folder).unwrap().flatten() {
        // The entry itself can have an old date: Windows updates the list of a folder later.
        let path = entry.path();
        let data = fs::metadata(&path).unwrap();
        let mut print = String::new();
        if data.is_dir() {
            list.extend(listing(&path));
        } else {
            print = private::checksum(&path).unwrap();
        }
        list.push((path, data.len(), data.modified().unwrap(), print));
    }
    list.sort();
    list
}

/// `ONECE_REAL_PROJECT` is a project folder, `ONECE_REAL_AUDIO` the audio of that beat on 1CE.
/// The test makes its own copy of the folder. `ONECE_REAL_FL` is FL64.exe when it is not the usual one.
#[cfg(windows)]
#[test]
#[ignore = "Explicit render in the FL Studio of this PC, on a copy, against the stand-in 1CE"]
fn a_real_project_gets_its_wav_and_stems() {
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap().flatten() {
            let to = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &to);
            } else {
                fs::copy(entry.path(), to).unwrap();
            }
        }
    }
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let mut fl = var("ONECE_REAL_FL");
    if fl.is_empty() {
        fl = r"C:\Program Files\Image-Line\FL Studio 2024\FL64.exe".into();
    }
    let current_desktop = var("ONECE_REAL_COMPATIBILITY") == "1";
    let config = json!({"executable": fl, "compatibilityMode": current_desktop});
    let project = PathBuf::from(var("ONECE_REAL_PROJECT"));
    let title = project.file_name().unwrap().to_str().unwrap().to_owned();

    let mut world = world();
    world.desk.real = Some(serde_json::from_value(config).unwrap());
    let mine = world.folder.path().join("projects").join(&title);
    copy(&project, &mine);
    let before = listing(&mine);
    let audio = fs::read(var("ONECE_REAL_AUDIO")).unwrap();
    let beat = world.server().beat(&title, audio);
    let items = vec![world.item(&beat, &title)];
    let started = begin(&world.shared, &world.desk, items, true).unwrap();
    assert_eq!(started["refused"], json!([]));
    let id = started["jobs"][0]["id"].as_str().unwrap().to_owned();

    let clock = std::time::Instant::now();
    let made = world.make(&id);
    println!("{:?} {}", clock.elapsed(), made.view());
    println!("{:?}", made.parts);
    assert_eq!(before, listing(&mine), "the project folder changed");
    assert_eq!(world.count("POST"), 0);
    assert_eq!(made.view()["check"]["same"], true);
    let done = world.add(&id).view();
    println!("{done}");
    assert_eq!(done["state"], "done");
    if let Some(keep) = Some(var("ONECE_REAL_KEEP")).filter(|keep| !keep.is_empty()) {
        let server = world.server();
        let row = &server.beats[server.find(&beat).unwrap()];
        for file in [row.wav, row.stems].into_iter().flatten() {
            let file = &server.files[file - 1];
            fs::write(Path::new(&keep).join(&file.name), &file.bytes).unwrap();
        }
    }
}
