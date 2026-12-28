//! A send from the first click to "Mark as sent", against a stand-in 1CE and a stand-in window:
//! no internet, no account and no WhatsApp.
use super::*;
use crate::{
    fl_send::cloud,
    stand_in::{self, Answer},
};
use std::{
    fs,
    sync::{Mutex, MutexGuard},
};

const PHONE: &str = "+55 11 91234-5678";

fn beat_id(index: usize) -> String {
    format!("22222222-2222-4222-8222-{index:012}")
}
fn wav(sound: &str) -> Vec<u8> {
    let mut bytes = b"RIFF0000WAVEfmt ".to_vec();
    bytes.extend(sound.repeat(1000).bytes());
    bytes
}
fn mp3() -> Vec<u8> {
    b"ID3 only an mp3".to_vec()
}

struct Row {
    title: String,
    audio: usize,
    wav: Option<usize>,
    deleted: bool,
}
#[derive(Default)]
struct Server {
    offline: bool,
    beats: Vec<Row>,
    files: Vec<Vec<u8>>,
    /// The files that were downloaded whole.
    got: Vec<usize>,
}
impl Server {
    fn file(&mut self, bytes: Vec<u8>) -> usize {
        self.files.push(bytes);
        self.files.len()
    }
    fn beat(&mut self, title: &str, audio: Vec<u8>, wav: Option<Vec<u8>>) -> String {
        let audio = self.file(audio);
        let wav = wav.map(|wav| self.file(wav));
        self.beats.push(Row {
            title: title.into(),
            audio,
            wav,
            deleted: false,
        });
        beat_id(self.beats.len() - 1)
    }
    fn answer(&mut self, request: &stand_in::Request) -> Option<Answer> {
        if self.offline {
            return None;
        }
        let path = request.path.strip_prefix("/api/library/files/").unwrap();
        let (kind, id) = path.split_once('/').unwrap();
        assert_eq!(request.method, "GET", "a send changes nothing on 1CE");
        if kind == "audio" {
            let id: usize = id.parse().unwrap();
            let bytes = &self.files[id - 1];
            if request.range.is_empty() {
                let body = bytes.clone();
                self.got.push(id);
                return Some(Answer {
                    status: 200,
                    head: String::new(),
                    body,
                });
            }
            return Some(Answer {
                status: 206,
                head: format!("content-range: bytes 0-3/{}\r\n", bytes.len()),
                body: bytes[..4].to_vec(),
            });
        }
        assert_eq!(kind, "beat");
        let index: usize = id.rsplit('-').next().unwrap().parse().unwrap();
        let beat = self.beats.get(index).filter(|beat| !beat.deleted);
        let (status, body) = match beat {
            None => (404, json!({"error": "Beat not found"})),
            Some(beat) => {
                let size = beat.wav.map(|wav| self.files[wav - 1].len());
                let row = json!({
                    "id": id, "title": beat.title, "audio_file_id": beat.audio.to_string(),
                    "wav_file_id": beat.wav, "wav_size": size,
                });
                (200, json!({ "beat": row }))
            }
        };
        Some(Answer {
            status,
            head: "content-type: application/json\r\n".into(),
            body: body.to_string().into_bytes(),
        })
    }
}

/// What the window did and what the person does in it.
#[derive(Default)]
struct Screen {
    page: Page,
    shown: Vec<Option<String>>,
    offer: Option<Offer>,
    given: Option<Given>,
}
struct Desk {
    origin: String,
    folder: PathBuf,
    screen: Mutex<Screen>,
}
impl Desk {
    fn screen(&self) -> MutexGuard<'_, Screen> {
        self.screen.lock().unwrap()
    }
}
impl SignIn for Desk {
    fn access(&self, _: Option<&str>) -> Result<StudioAccess, String> {
        Ok(StudioAccess {
            token: "dsk_test".into(),
            api: self.origin.clone(),
            account: "one".into(),
        })
    }
    fn signed_url(&self) -> fn(&str) -> Result<Url, String> {
        |url| Url::parse(url).map_err(|error| error.to_string())
    }
}
impl Outside for Desk {
    fn wavs(&self) -> Result<Wavs, Refused> {
        Ok(Wavs(self.folder.join("wavs")))
    }
    fn folders(&self) -> Result<PathBuf, Refused> {
        Ok(self.folder.join("sends"))
    }
    fn page(&self) -> Page {
        self.screen().page
    }
    fn show(&self, phone: Option<&str>) -> Result<(), Refused> {
        let mut screen = self.screen();
        screen.shown.push(phone.map(str::to_owned));
        if phone.is_some() || screen.page == Page::Closed {
            screen.page = Page::Loading;
        }
        Ok(())
    }
    fn offer(&self, offer: Option<Offer>) {
        let mut screen = self.screen();
        screen.given = None;
        screen.offer = offer;
    }
    fn given(&self) -> Option<Given> {
        self.screen().given.take()
    }
}

struct World {
    sends: Sends,
    contacts: Contacts,
    desk: Desk,
    server: Arc<Mutex<Server>>,
    client: reqwest::Client,
    folder: tempfile::TempDir,
}
fn world() -> World {
    let folder = tempfile::tempdir().unwrap();
    let sends = Sends::default();
    sends.load(folder.path().join("whatsapp-sends")).unwrap();
    let server = Arc::new(Mutex::new(Server::default()));
    let own = server.clone();
    World {
        sends,
        contacts: Contacts::new(folder.path().join("contacts.json")),
        desk: Desk {
            origin: stand_in::serve(move |request, _| own.lock().unwrap().answer(request)),
            folder: folder.path().into(),
            screen: Mutex::default(),
        },
        server,
        client: cloud::client(),
        folder,
    }
}
impl World {
    fn server(&self) -> MutexGuard<'_, Server> {
        self.server.lock().unwrap()
    }
    /// A beat whose WAV only this PC has.
    fn here(&self, beat: &str, title: &str, sound: &str) {
        let made = self.folder.path().join("made");
        fs::write(&made, wav(sound)).unwrap();
        let wavs = self.desk.wavs().unwrap();
        wavs.keep(beat, title, &made, sound).unwrap();
        fs::remove_file(made).unwrap();
    }
    fn begin(&self, beats: &[&str], phone: Option<&str>, again: bool) -> Result<Value, Refused> {
        let beats = beats.iter().map(|beat| beat.to_string()).collect();
        let to = To {
            contact: None,
            phone: phone.map(str::to_owned),
        };
        begin(&self.sends, &self.contacts, &self.desk, beats, to, again)
    }
    fn start(&self, beats: &[&str]) -> String {
        let send = self.begin(beats, Some(PHONE), false).unwrap();
        assert_eq!(send["state"], "preparing");
        send["id"].as_str().unwrap().into()
    }
    /// One turn of the worker.
    fn step(&self, id: &str) -> Value {
        work::step(&self.sends, &self.desk, &self.client, id);
        self.sends.get(id).unwrap().view()
    }
    /// The page shows this now, and the worker looks.
    fn page(&self, id: &str, page: Page) -> Value {
        self.desk.screen().page = page;
        self.step(id)
    }
    fn click(&self, id: &str, given: Given) -> Value {
        self.desk.screen().given = Some(given);
        self.step(id)
    }
    /// A send whose files wait for "Document".
    fn ready(&self, beats: &[&str]) -> String {
        let id = self.start(beats);
        assert_eq!(self.step(&id)["state"], "connecting");
        assert_eq!(self.page(&id, Page::Chats)["state"], "ready");
        id
    }
    fn end(&self, id: &str, edit: fn(&mut Send) -> Result<(), Refused>) -> Value {
        end(&self.sends, &self.desk, id, edit).unwrap()
    }
    fn offered(&self) -> Vec<(String, Vec<u8>)> {
        let offer = self.desk.screen().offer.clone().unwrap();
        let read = |(path, size): (PathBuf, u64)| {
            let bytes = fs::read(&path).unwrap();
            assert_eq!(bytes.len() as u64, size);
            let name = path.file_name().unwrap().to_str().unwrap();
            (name.to_owned(), bytes)
        };
        offer.0.into_iter().map(read).collect()
    }
    fn kept(&self, id: &str) -> bool {
        self.desk.folders().unwrap().join(id).exists()
    }
}
fn code<T: std::fmt::Debug>(refused: Result<T, Refused>) -> &'static str {
    refused.unwrap_err().code
}

#[test]
fn brings_the_wav_files_to_the_chat_and_the_person_sends_them() {
    let world = world();
    let (next_to_mp3, as_audio, here) = {
        let mut server = world.server();
        (
            server.beat("angry 140 g @tof", mp3(), Some(wav("angry"))),
            server.beat("echo 160 a", wav("echo"), None),
            // two beats with one title
            server.beat("ANGRY 140 g @tof", mp3(), None),
        )
    };
    world.here(&here, "ANGRY 140 g @tof", "here");
    let saved = world.contacts.save(None, "Ana", PHONE).unwrap();

    let id = world.start(&[&next_to_mp3, &as_audio, &here, &as_audio]);
    let send = world.sends.get(&id).unwrap().view();
    assert_eq!(send["contact"]["id"], json!(saved.id));
    assert_eq!(send["files"].as_array().unwrap().len(), 3);
    assert_eq!(send["size"], json!(send["progress"]["total"]));
    assert_eq!(send["can"]["files"], false);

    let send = world.step(&id);
    assert_eq!(send["message"], "Opening WhatsApp");
    assert_eq!(
        world.desk.screen().shown,
        [Some("+5511912345678".to_owned())]
    );
    assert_eq!(send["can"]["files"], true);
    assert_eq!(send["can"]["done"], false);
    // nothing goes in before the chats are on screen
    assert_eq!(world.step(&id)["state"], "connecting");
    let send = world.page(&id, Page::Code);
    assert_eq!(
        send["message"],
        "Scan the QR code in the WhatsApp window with your phone."
    );
    assert!(world.desk.screen().offer.is_none());

    let send = world.page(&id, Page::Chats);
    assert_eq!(send["state"], "ready");
    assert_eq!(send["can"]["done"], true);
    let files = [
        ("angry 140 g @tof.wav".to_owned(), wav("angry")),
        ("echo 160 a.wav".to_owned(), wav("echo")),
        ("ANGRY 140 g @tof (2).wav".to_owned(), wav("here")),
    ];
    assert_eq!(world.offered(), files);
    // the one on this PC was not downloaded, and no MP3 was
    assert_eq!(world.server().got, [2, 3]);

    let other = world.click(&id, Given::Other);
    assert_eq!(other["state"], "ready");
    assert!(other["message"]
        .as_str()
        .unwrap()
        .starts_with("Click Document"));
    assert_eq!(world.click(&id, Given::Refused)["state"], "ready");
    let send = world.click(&id, Given::Files);
    assert_eq!(send["state"], "attached");
    assert_eq!(
        send["message"],
        "The WAV files are in WhatsApp, not sent yet. Press Send there."
    );
    // the app never says "sent" by itself
    assert_eq!(world.step(&id)["state"], "attached");
    // opening it again must not throw away the files that wait in the chat
    open(&world.sends, &world.desk, &id).unwrap();
    assert_eq!(world.desk.screen().shown.last(), Some(&None));
    assert_eq!(world.desk.screen().page, Page::Chats);

    let (folder, _) = folder(&world.sends, &world.desk, &id).unwrap();
    assert!(folder.join("echo 160 a.wav").is_file());
    let send = world.end(&id, Send::done);
    assert_eq!(send["state"], "done");
    assert!(world.desk.screen().offer.is_none());
    // WhatsApp may still read the files; they go when the window closed
    assert!(world.kept(&id));
    sweep(&world.sends, world.desk.folders());
    assert!(!world.kept(&id));
    assert!(world.desk.wavs().unwrap().find(&here).is_some());
}

#[test]
fn never_sends_an_mp3_in_place_of_the_wav() {
    let world = world();
    let (good, only_mp3, gone, fake) = {
        let mut server = world.server();
        (
            server.beat("good", mp3(), Some(wav("good"))),
            server.beat("only mp3", mp3(), None),
            server.beat("gone", mp3(), Some(wav("gone"))),
            server.beat("fake", mp3(), Some(mp3())),
        )
    };
    world.server().beats[2].deleted = true;
    let refused = world.begin(&[&good, &only_mp3], None, false).unwrap_err();
    assert_eq!(
        (refused.code, refused.beats),
        ("wav_missing", vec![only_mp3])
    );
    let refused = world.begin(&[&good, &gone], None, false).unwrap_err();
    assert_eq!((refused.code, refused.beats), ("beat_gone", vec![gone]));
    assert_eq!(world.sends.list().len(), 0);

    // 1CE calls it a WAV, but it is not one
    let id = world.start(&[&fake]);
    let send = world.step(&id);
    assert_eq!(
        (&send["state"], &send["code"]),
        (&json!("failed"), &json!("wav_missing"))
    );
    assert!(world.desk.screen().shown.is_empty());
    assert_eq!(send["can"]["files"], false);
}

#[test]
fn asks_before_the_same_beat_goes_to_the_same_person_again() {
    let world = world();
    let one = world.server().beat("one", mp3(), Some(wav("one")));
    let two = world.server().beat("two", mp3(), Some(wav("two")));
    let id = world.ready(&[&one]);
    // one window, one "Document": one send at a time
    assert_eq!(code(world.begin(&[&two], None, false)), "send_busy");
    world.end(&id, Send::done);

    let both: &[&str] = &[&one, &two];
    let refused = world
        .begin(both, Some("+5511 9 1234 5678"), false)
        .unwrap_err();
    assert_eq!(
        (refused.code, refused.beats),
        ("already_sent", vec![one.clone()])
    );
    assert_eq!(
        refused.error,
        "You already sent this beat to +5511912345678."
    );
    // another person, another beat or a yes from the person
    for (beats, phone, again) in [
        (both, "+5511900000000", false),
        (&both[1..], PHONE, false),
        (both, PHONE, true),
    ] {
        let send = world.begin(beats, Some(phone), again).unwrap();
        assert_eq!(send["files"].as_array().unwrap().len(), beats.len());
        world.end(send["id"].as_str().unwrap(), Send::cancel);
    }
}

#[test]
fn refuses_what_cannot_start() {
    let world = world();
    let beat = world.server().beat("one", mp3(), Some(wav("one")));
    assert_eq!(code(world.begin(&[], None, false)), "nothing_needed");
    let many: Vec<_> = (0..31).map(beat_id).collect();
    let many: Vec<_> = many.iter().map(String::as_str).collect();
    assert_eq!(code(world.begin(&many, None, false)), "too_many");
    assert_eq!(
        code(world.begin(&[&beat], Some("91234-5678"), false)),
        "phone_invalid"
    );
    let nobody = To {
        contact: Some(beat_id(9)),
        phone: None,
    };
    let refused = begin(
        &world.sends,
        &world.contacts,
        &world.desk,
        vec![beat.clone()],
        nobody,
        false,
    );
    assert_eq!(code(refused), "contact_gone");
    world.server().offline = true;
    assert_eq!(code(world.begin(&[&beat], None, false)), "offline");
    assert!(world.sends.list().is_empty());
}

#[test]
fn a_closed_window_waits_for_the_person() {
    let world = world();
    let beat = world.server().beat("one", mp3(), Some(wav("one")));
    let id = world.start(&[&beat]);
    world.step(&id);
    let send = world.page(&id, Page::Closed);
    assert_eq!(
        send["message"],
        "The WhatsApp window is closed. Open it to go on."
    );
    assert_eq!(send["can"]["done"], false);

    // back in the chat, "Document" gets the files again
    open(&world.sends, &world.desk, &id).unwrap();
    assert_eq!(world.desk.screen().shown.len(), 2);
    world.page(&id, Page::Chats);
    world.click(&id, Given::Files);
    let send = world.page(&id, Page::Closed);
    assert_eq!(send["state"], "connecting");
    // it may have gone out before the window closed: only the person knows
    assert_eq!(send["can"]["done"], true);
    assert!(send["message"]
        .as_str()
        .unwrap()
        .contains("mark them as sent"));
    world.desk.screen().offer = None;
    assert_eq!(world.page(&id, Page::Chats)["state"], "ready");
    assert_eq!(world.offered().len(), 1);

    // nobody chosen: the person picks the chat, and the window stays where it is
    world.end(&id, Send::cancel);
    let send = world.begin(&[&beat], None, false).unwrap();
    assert_eq!(send["contact"], Value::Null);
    let send = world.step(send["id"].as_str().unwrap());
    assert_eq!(world.desk.screen().shown.last(), Some(&None));
    let send = world.step(send["id"].as_str().unwrap());
    assert!(send["message"]
        .as_str()
        .unwrap()
        .starts_with("In WhatsApp, open the chat"));
}

#[test]
fn stops_when_the_person_cancels() {
    let world = world();
    let beat = world.server().beat("one", mp3(), Some(wav("one")));
    let id = world.start(&[&beat]);
    let send = world.end(&id, Send::cancel);
    assert_eq!(send["message"], "Stopped. Nothing was sent.");
    assert_eq!(world.step(&id)["state"], "cancelled");
    assert!(world.desk.screen().shown.is_empty());

    let id = world.ready(&[&beat]);
    let send = world.end(&id, Send::cancel);
    assert_eq!(
        send["message"],
        "Stopped. Nothing more goes from the app to WhatsApp."
    );
    assert!(world.desk.screen().offer.is_none());
    // a click that was on its way changes nothing
    assert_eq!(world.click(&id, Given::Files)["state"], "cancelled");
    assert_eq!(
        code(end(&world.sends, &world.desk, &id, Send::done)),
        "not_now"
    );
    // with the window closed, the files go at once
    world.desk.screen().page = Page::Closed;
    let id = world.start(&[&beat]);
    world.step(&id);
    world.desk.screen().page = Page::Closed;
    assert!(world.kept(&id));
    world.end(&id, Send::cancel);
    assert!(!world.kept(&id));
}

#[test]
fn a_new_try_takes_the_wav_that_1ce_has_now() {
    let world = world();
    let one = world.server().beat("one", mp3(), Some(wav("one")));
    let two = world.server().beat("two", mp3(), Some(wav("two")));
    let id = world.ready(&[&one, &two]);
    let path = world.desk.folders().unwrap().join(&id).join("one.wav");
    fs::write(&path, b"RIFF").unwrap();
    assert_eq!(code(folder(&world.sends, &world.desk, &id)), "file_gone");
    let send = world.click(&id, Given::Gone);
    assert_eq!(
        (&send["state"], &send["code"]),
        (&json!("failed"), &json!("file_gone"))
    );
    assert!(world.desk.screen().offer.is_none());

    // meanwhile another WAV of the same length took the place of the second one
    let new = world.server().file(wav("2wo"));
    world.server().beats[1].wav = Some(new);
    world.server().got.clear();
    let send = again(&world.sends, &world.desk, &id).unwrap();
    assert_eq!(
        (&send["state"], &send["error"]),
        (&json!("preparing"), &Value::Null)
    );
    world.step(&id);
    world.page(&id, Page::Chats);
    let offered = world.offered();
    assert_eq!(offered[0].1, wav("one"));
    assert_eq!(offered[1].1, wav("2wo"));
    assert_eq!(world.server().got, [2, new]);
    assert_eq!(code(again(&world.sends, &world.desk, &id)), "not_now");
}

#[test]
fn takes_the_file_of_this_pc_only_when_1ce_has_the_same_one() {
    let world = world();
    let beat = world.server().beat("one", mp3(), Some(wav("one")));
    world.here(&beat, "one", "abc");
    let id = world.ready(&[&beat]);
    assert_eq!(world.offered()[0].1, wav("one"));
    world.end(&id, Send::cancel);

    world.desk.wavs().unwrap().uploaded(&beat, "abc", 2);
    let id = world.ready(&[&beat]);
    assert_eq!(world.offered()[0].1, wav("abc"));
    assert_eq!(world.server().got, [2]);
    world.end(&id, Send::cancel);
}

#[test]
fn an_open_send_does_not_go_on_by_itself_after_a_restart() {
    let world = world();
    let beat = world.server().beat("one", mp3(), Some(wav("one")));
    let id = world.ready(&[&beat]);
    let later = Sends::default();
    later
        .load(world.folder.path().join("whatsapp-sends"))
        .unwrap();
    sweep(&later, world.desk.folders());
    let send = later.get(&id).unwrap().view();
    assert_eq!(
        (&send["state"], &send["code"]),
        (&json!("failed"), &json!("interrupted"))
    );
    // it may have gone out before: the person can say so, or try again with the same files
    assert_eq!(
        (&send["can"]["done"], &send["can"]["retry"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(folder(&later, &world.desk, &id).unwrap().1.id, id);
    later.remove(&id).unwrap();
    sweep(&later, world.desk.folders());
    assert!(!world.kept(&id));
}

#[test]
fn sweeps_only_its_own_folders() {
    let world = world();
    let sends = world.desk.folders().unwrap();
    for name in ["not mine", &beat_id(1)] {
        fs::create_dir_all(sends.join(name)).unwrap();
    }
    sweep(&world.sends, world.desk.folders());
    assert!(world.kept("not mine"));
    assert!(!world.kept(&beat_id(1)));
}
