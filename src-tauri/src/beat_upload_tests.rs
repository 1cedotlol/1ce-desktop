//! Uploads against a stand-in 1CE on this computer, with the files that the engine makes.
use super::*;
use crate::{
    desktop_upload::StudioAccess,
    fl_send::cloud::{KEPT_STEMS, PUBLISHED},
    render::finalize::tests::{delivered, Delivered},
    stand_in::{self, Answer},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Mutex;

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Clone, Default)]
struct File {
    sha: String,
    name: String,
    bytes: Vec<u8>,
    ready: bool,
}
#[derive(Default)]
struct Server {
    files: Vec<File>,
    /// The audio and the stems of each beat.
    beats: Vec<(u64, Option<u64>)>,
    published: bool,
    log: Vec<String>,
    /// Answers instead of the real one, once each: end of the route, status, head, body.
    says: Vec<(&'static str, u16, &'static str, &'static str)>,
    /// Routes that do their work but whose answer never arrives, once each.
    lost: Vec<&'static str>,
    refused: Vec<String>,
}
impl Server {
    fn answer(&mut self, path: &str, body: &[u8], origin: &str) -> (u16, Value) {
        let route: Vec<_> = path.trim_start_matches('/').split('/').collect();
        let error = |code, text: &str| (code, json!({ "error": text }));
        let beat = |index: usize| format!("22222222-2222-4222-8222-{index:012}");
        if let ["put", id] = route[..] {
            self.files[id.parse::<usize>().unwrap() - 1].bytes = body.into();
            return (200, json!({}));
        }
        let body: Value = serde_json::from_slice(body).unwrap_or_default();
        let text = |field: &str| body[field].as_str().unwrap().to_owned();
        match route[2..] {
            ["files", "init"] => {
                let sha = text("sha256");
                if let Some(at) = self.files.iter().position(|f| f.sha == sha && f.ready) {
                    return (200, json!({"id": at + 1, "reused": true}));
                }
                self.files.push(File {
                    sha,
                    name: text("name"),
                    ..File::default()
                });
                let id = self.files.len();
                let url = format!("{origin}/put/{id}");
                (201, json!({"id": id, "uploadUrl": url}))
            }
            ["files", id, "complete"] => {
                let file = &mut self.files[id.parse::<usize>().unwrap() - 1];
                if file.bytes.is_empty() {
                    return error(409, "Upload not found in storage");
                }
                assert_eq!(file.sha, sha(&file.bytes));
                file.ready = true;
                (200, json!({"id": id.parse::<u64>().unwrap()}))
            }
            ["files", "beats"] => {
                let audio = body["audioFileId"].as_u64().unwrap();
                if let Some(at) = self.beats.iter().position(|beat| beat.0 == audio) {
                    // as the real one: the stems of the request are ignored
                    return (200, json!({"id": beat(at), "reused": true}));
                }
                self.beats.push((audio, body["stemsFileId"].as_u64()));
                let id = beat(self.beats.len() - 1);
                (201, json!({"id": id, "reused": false}))
            }
            ["projects", "beat", id, "stems-binding"] if self.published => {
                assert_eq!(id, beat(0));
                error(404, "Private beat not found")
            }
            ["projects", "beat", id, "stems-binding"] => {
                let number = |field: &str| text(field).parse::<u64>().unwrap();
                let (audio, stems) = (number("audioFileId"), number("stemsFileId"));
                let at = self.beats.iter().position(|beat| beat.0 == audio).unwrap();
                assert_eq!(id, beat(at));
                assert_eq!(text("audioSha256"), self.files[audio as usize - 1].sha);
                assert_eq!(text("stemsSha256"), self.files[stems as usize - 1].sha);
                if *self.beats[at].1.get_or_insert(stems) != stems {
                    return error(409, "This beat already has stems; existing stems were kept");
                }
                (200, json!({"reused": false}))
            }
            _ => error(404, "Not found"),
        }
    }
    fn count(&self, route: &str) -> usize {
        self.log.iter().filter(|path| path.contains(route)).count()
    }
    fn stems(&self, beat: usize) -> &File {
        &self.files[self.beats[beat].1.unwrap() as usize - 1]
    }
}

struct World {
    server: Arc<Mutex<Server>>,
    origin: String,
    account: &'static str,
    signed: Cell<usize>,
    records: tempfile::TempDir,
    waits: RefCell<Vec<u64>>,
}
impl SignIn for World {
    fn access(&self, old: Option<&str>) -> Result<StudioAccess, String> {
        self.signed
            .set(self.signed.get() + usize::from(old.is_some()));
        Ok(StudioAccess {
            token: format!("token-{}", self.signed.get()),
            api: self.origin.clone(),
            account: self.account.into(),
        })
    }
    fn signed_url(&self) -> fn(&str) -> Result<reqwest::Url, String> {
        |url| reqwest::Url::parse(url).map_err(|error| error.to_string())
    }
}
fn world() -> World {
    let server = Arc::new(Mutex::new(Server::default()));
    let held = server.clone();
    let origin = stand_in::serve(move |request, own| {
        let mut server = held.lock().unwrap();
        let path = &request.path;
        server.log.push(path.clone());
        let says = server.says.iter().position(|says| path.ends_with(says.0));
        let (status, head, body) = if server.refused.contains(&request.access) {
            (401, "", "{}".to_owned())
        } else if let Some(at) = says {
            let (_, status, head, body) = server.says.remove(at);
            (status, head, body.to_owned())
        } else {
            let (status, body) = server.answer(path, &request.body, own);
            (status, "", body.to_string())
        };
        if let Some(at) = server.lost.iter().position(|route| path.ends_with(route)) {
            server.lost.remove(at);
            return None;
        }
        Some(Answer {
            status,
            head: format!("content-type: application/json\r\n{head}"),
            body: body.into_bytes(),
        })
    });
    World {
        server,
        origin,
        account: "one",
        signed: Cell::new(0),
        records: tempfile::tempdir().unwrap(),
        waits: RefCell::default(),
    }
}
impl World {
    fn server(&self) -> std::sync::MutexGuard<'_, Server> {
        self.server.lock().unwrap()
    }
    fn upload(&self, files: &Files) -> Result<Uploaded, String> {
        self.waits.borrow_mut().clear();
        let wait = |seconds| self.waits.borrow_mut().push(seconds);
        upload_with(self, self.records.path(), files, wait)
    }
    fn send(&self, beat: &Delivered) -> Result<Uploaded, String> {
        self.upload(&Files::delivered(TITLE, &beat.receipt).unwrap())
    }
}

const TITLE: &str = "Edited title 140 F#m @tof";

#[test]
fn an_export_goes_up_with_the_stems_that_the_engine_made() {
    for (format, ending) in [("both", "mp3"), ("mp3", "mp3"), ("wav", "wav")] {
        let (world, beat) = (world(), delivered(format, true));
        let sent = world.send(&beat).unwrap();
        assert_eq!((sent.reused, sent.stems, sent.note), (false, true, None));
        let server = world.server();
        assert_eq!(server.beats.len(), 1);
        assert_eq!(server.files[0].name, format!("{TITLE}.{ending}"));
        let zip = server.stems(0);
        assert_eq!(zip.name, format!("{TITLE} stems.zip"));
        // the same ZIP as in Send from FL, with the stems of this export and nothing else
        let again = tempfile::tempdir().unwrap();
        let again = again.path().join("again.zip");
        let audio = attempt_audio(&beat.attempt).unwrap();
        pack_stems(audio, &beat.attempt, &again, &AtomicBool::new(false)).unwrap();
        assert_eq!(zip.bytes, fs::read(again).unwrap());
        let has = |name: &[u8]| zip.bytes.windows(name.len()).any(|part| part == name);
        assert!(zip.bytes.starts_with(b"PK") && has(b"Kick.wav"));
        assert!(!has(b"Master.wav") && !has(b"Current.wav"));
    }
}

#[test]
fn a_wav_only_export_goes_up_without_stems_and_without_a_warning() {
    let (world, beat) = (world(), delivered("wav", false));
    let sent = world.send(&beat).unwrap();
    assert_eq!((sent.reused, sent.stems, sent.note), (false, false, None));
    let server = world.server();
    assert_eq!(server.files.len(), 1);
    assert_eq!(server.files[0].name, format!("{TITLE}.wav"));
    assert!(server.files[0].bytes.starts_with(b"RIFF"));
}

#[test]
fn a_beat_that_was_on_1ce_gets_the_stems_or_the_app_says_why_not() {
    let (world, beat) = (world(), delivered("wav", true));
    // an older version of the app sent only the audio
    let path = beat.attempt.join("master_Master.wav");
    let audio = Files::picked(TITLE, path.to_str().unwrap(), None).unwrap();
    assert!(!world.upload(&audio).unwrap().reused);
    assert_eq!(world.server().beats[0].1, None);

    let sent = world.send(&beat).unwrap();
    assert_eq!((sent.reused, sent.stems, sent.note), (true, true, None));
    assert!(world.server().stems(0).bytes.starts_with(b"PK"));
    // once more is fine
    assert!(world.send(&beat).unwrap().stems);

    world.server().beats[0].1 = Some(99);
    let sent = world.send(&beat).unwrap();
    assert_eq!((sent.stems, sent.note.as_deref()), (false, Some(KEPT_STEMS)));
    assert_eq!(world.server().beats[0].1, Some(99));

    world.server().published = true;
    let sent = world.send(&beat).unwrap();
    assert_eq!((sent.stems, sent.note.as_deref()), (false, Some(PUBLISHED)));
}

#[test]
fn without_the_private_copies_the_audio_goes_up_and_the_app_says_that_the_stems_did_not() {
    for stems in [true, false] {
        let (world, beat) = (world(), delivered("wav", stems));
        fs::remove_dir_all(&beat.attempt).unwrap();
        let sent = world.send(&beat).unwrap();
        assert!(!sent.stems);
        assert_eq!(sent.note.as_deref(), stems.then_some(STEMS_LOST));
        assert_eq!(world.server().files[0].name, format!("{TITLE}.wav"));
    }
}

#[test]
fn files_that_cannot_go_up_say_why_before_anything_is_sent() {
    let (world, beat) = (world(), delivered("wav", true));
    let mut late = beat.receipt.clone();
    late.upload_ready = false;
    assert!(Files::delivered(TITLE, &late).is_err());
    assert!(Files::delivered("", &beat.receipt).is_err());

    let mut large = attempt_audio(&beat.attempt).unwrap();
    large.iter_mut().for_each(|file| file.bytes = WAV_LIMIT + 1);
    let error = Files::exported(TITLE, &beat.attempt, large).err().unwrap();
    assert!(error.contains("over 150 MB"), "{error}");

    let files = Files::delivered(TITLE, &beat.receipt).unwrap();
    fs::write(beat.attempt.join("master_Master.wav"), b"RIFF other").unwrap();
    let error = world.upload(&files).unwrap_err();
    assert!(error.contains("changed on this PC"), "{error}");
    assert!(world.server().log.is_empty());
}

#[test]
fn a_bad_connection_is_tried_again_without_sending_a_file_twice() {
    let (world, beat) = (world(), delivered("both", true));
    {
        let mut server = world.server();
        server.says = vec![
            ("/files/init", 503, "", "{}"),
            ("/files/init", 429, "retry-after: 7\r\n", "{}"),
        ];
        server.lost = vec!["/complete", "/files/beats"];
    }
    let sent = world.send(&beat).unwrap();
    // the beat whose answer got lost is the one of this upload
    assert_eq!((sent.reused, sent.stems, sent.note), (false, true, None));
    // a file that got there starts the count again
    assert_eq!(*world.waits.borrow(), [2, 7, 15, 2]);
    let server = world.server();
    assert_eq!((server.beats.len(), server.files.len()), (1, 2));
    assert_eq!(server.count("/put/"), 2);
}

#[test]
fn a_full_account_stops_at_once_and_says_what_to_do() {
    let (world, beat) = (world(), delivered("wav", false));
    let full = r#"{"error":"Account upload quota reached"}"#;
    world.server().says = vec![("/files/init", 429, "", full)];
    let error = world.send(&beat).unwrap_err();
    assert_eq!(
        error,
        "Your 1CE storage is full. Free some space on 1CE and try again."
    );
    assert!(world.waits.borrow().is_empty());
}

#[test]
fn an_upload_that_gave_up_goes_on_from_the_same_file_later() {
    let (mut world, beat) = (world(), delivered("wav", false));
    world.server().says = vec![("/complete", 503, "", "{}"); 5];
    let error = world.send(&beat).unwrap_err();
    assert_eq!(
        error,
        "1CE is busy right now. The files are safe on this PC. Try again in a few minutes."
    );
    assert_eq!(*world.waits.borrow(), WAITS);
    assert!(world.server().beats.is_empty());

    assert!(!world.send(&beat).unwrap().reused);
    assert!(world.waits.borrow().is_empty());
    assert_eq!(world.server().count("/files/init"), 1);
    assert_eq!(world.server().count("/put/"), 1);

    // the number of the file means nothing in another account
    world.account = "two";
    world.server().files[0].sha = "of someone else".into();
    world.send(&beat).unwrap();
    assert_eq!(world.server().count("/files/init"), 2);

    // 1CE asks for a pause that is too long to sit through
    world.account = "three";
    world.server().says = vec![("/files/init", 429, "retry-after: 600\r\n", "{}")];
    let error = world.send(&beat).unwrap_err();
    assert!(error.ends_with("Try again in 10 minutes."), "{error}");
    assert!(world.waits.borrow().is_empty());
}

#[test]
fn a_record_of_the_last_version_still_counts_and_a_broken_one_does_not_stop() {
    let (world, beat) = (world(), delivered("wav", false));
    let bytes = fs::read(beat.attempt.join("master.wav")).unwrap();
    let record = world.records.path().join(format!("one-{}.json", sha(&bytes)));
    let old = json!({"account": 0, "audio": {"sha256": sha(&bytes), "id": 1, "ready": true}, "stems": null});
    fs::write(&record, old.to_string()).unwrap();
    world.send(&beat).unwrap();
    assert_eq!(*world.server().log, ["/api/library/files/beats"]);

    fs::write(&record, b"{").unwrap();
    world.send(&beat).unwrap();
    assert_eq!(world.server().count("/put/"), 1);
}

#[test]
fn a_refused_sign_in_is_renewed_and_files_that_1ce_lost_go_up_again() {
    let (world, beat) = (world(), delivered("wav", false));
    let gone = r#"{"error":"Assets must be owned by you and ready"}"#;
    {
        let mut server = world.server();
        server.refused.push("Bearer token-0".into());
        server.says = vec![("/files/beats", 400, "", gone)];
    }
    assert!(!world.send(&beat).unwrap().reused);
    assert_eq!(world.signed.get(), 1);
    assert!(world.waits.borrow().is_empty());
    assert_eq!(world.server().beats.len(), 1);
}
