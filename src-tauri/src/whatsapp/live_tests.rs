//! The real window with the real browser engine, hidden. By hand, because it needs WebView2 and
//! a desktop, one test at a time because an app wants a process for itself:
//! `cargo test --lib --features live-tests -- --nocapture live_tests::the_window`
//! `cargo test --lib --features live-tests -- --nocapture live_tests::whatsapp`
use super::{
    window::{Given, Offer, Page, Window, HOME, LABEL},
    *,
};
use crate::stand_in::{self, Answer};
use std::{
    sync::{mpsc, Mutex},
    time::{Duration, Instant},
};
use tauri::{RunEvent, WebviewWindow};

/// The parts of WhatsApp Web that the app looks at. The sign-in stays in the profile.
const PAGE: &str = r#"<!doctype html><title>stand-in</title><body><script>
  const picked = {};
  function draw() {
    if (!localStorage.in) {
      document.body.innerHTML = '<div data-ref="x"><canvas></canvas></div>';
      return;
    }
    document.body.innerHTML = `<div id="pane-side"></div>
      <input id="document" type="file" accept="*" multiple>
      <input id="photos" type="file" accept="image/*,video/mp4" multiple>
      <button id="loose">Document</button>`;
    for (const input of document.querySelectorAll('input'))
      input.onchange = () => keep(input.id, input.files);
    document.querySelector('#loose').onclick = () => {
      const input = Object.assign(document.createElement('input'), {type: 'file', multiple: true});
      input.onchange = () => keep('loose', input.files);
      input.click();
    };
  }
  async function keep(id, files) {
    picked[id] = await Promise.all([...files].map(async f => [f.name, await f.text()].join('=')));
  }
  setTimeout(draw, 300);
</script>"#;

/// Runs `work` next to the event loop of an app without windows.
fn with_app(work: impl FnOnce(AppHandle) + std::marker::Send + 'static) {
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    context.config_mut().identifier = "lol.onece.desktop.test".into();
    let app = tauri::Builder::default()
        .any_thread()
        .manage(WhatsApp::default())
        .invoke_handler(tauri::generate_handler![super::whatsapp_status])
        .build(context)
        .unwrap();
    let handle = app.handle().clone();
    let worker = std::thread::spawn(move || {
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(handle.clone())));
        handle.exit(0);
        done.is_ok()
    });
    app.run_return(|_, event| {
        if let RunEvent::ExitRequested { api, code, .. } = event {
            if code.is_none() {
                api.prevent_exit();
            }
        }
    });
    assert!(worker.join().unwrap());
}
fn wait(what: &str, mut until: impl FnMut() -> bool) {
    let start = Instant::now();
    while !until() {
        assert!(
            start.elapsed() < Duration::from_secs(40),
            "waited for: {what}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
fn ask(window: &WebviewWindow, script: &str) -> String {
    let (answer, answered) = mpsc::channel();
    let told = move |text| drop(answer.send(text));
    window.eval_with_callback(script, told).unwrap();
    answered.recv_timeout(Duration::from_secs(10)).unwrap()
}
/// A click as a person makes it: only then a page may open the file window.
fn click(window: &WebviewWindow, id: &str) {
    let expression = format!("document.querySelector('#{id}').click()");
    window::gesture(window, &expression);
}

#[test]
fn the_window_gives_the_files_to_document_only() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_owned();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    let page = |body: &str| Answer {
        status: 200,
        head: "content-type: text/html\r\n".into(),
        body: body.into(),
    };
    let origin = stand_in::serve(move |request, _| {
        seen.lock().unwrap().push(request.path.clone());
        Some(page(PAGE))
    });
    let other = stand_in::serve(move |_, _| Some(page("elsewhere")));
    let here = format!("{origin:?}");
    with_app(move |app| {
        let ended = Arc::new(Mutex::new(0));
        let closed = ended.clone();
        let whatsapp = Window::new(
            app.clone(),
            Url::parse(&origin).unwrap(),
            root.join("profile"),
            root.join("state.json"),
            move || *closed.lock().unwrap() += 1,
        );
        let state = || serde_json::to_value(whatsapp.status()).unwrap()["state"].clone();
        assert_eq!(state(), "disconnected");
        let start = Instant::now();
        whatsapp.show(Some("+5511912345678")).unwrap();
        wait("the QR code", || whatsapp.page() == Page::Code);
        println!("QR code after {:?}", start.elapsed());
        assert_eq!(state(), "waiting");
        let view = app.get_webview_window(LABEL).unwrap();

        // the phone reads the code: the chat opens again
        ask(&view, "localStorage.in = 1; draw()");
        wait("the chats", || whatsapp.page() == Page::Chats);
        assert_eq!(state(), "connected");
        let chats = log.lock().unwrap().clone();
        let chats = chats
            .iter()
            .filter(|path| *path == "/send?phone=5511912345678");
        assert_eq!(chats.count(), 2);

        // the page cannot use the app, and cannot leave
        ask(
            &view,
            "window.told = 'nothing'; const api = window.__TAURI_INTERNALS__; api ? \
             api.invoke('whatsapp_status').then(() => told = 'answered', e => told = 'no: ' + e) \
             : told = 'no: there is no bridge'",
        );
        wait("the refusal", || ask(&view, "told") != "\"nothing\"");
        let told = ask(&view, "told");
        println!("the page asked the app: {told}");
        assert!(told.starts_with("\"no: "), "{told}");
        ask(&view, &format!("location.href = '{other}/'"));
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(ask(&view, "location.origin"), here);
        assert_eq!(ask(&view, "document.title"), "\"stand-in\"");

        let files = ["angry 140 g @tof.wav", "ночь 90 d#.wav"].map(|name| root.join(name));
        for (file, sound) in files.iter().zip(["one", "two"]) {
            std::fs::write(file, sound).unwrap();
        }
        let offer = Offer(files.iter().map(|file| (file.clone(), 3)).collect());
        whatsapp.offer(Some(offer.clone()));
        std::thread::sleep(Duration::from_millis(300));
        let mut given = None;
        let mut next = || {
            wait("an answer", || {
                given = whatsapp.given();
                given.is_some()
            });
            given.take().unwrap()
        };
        click(&view, "photos");
        assert_eq!(next(), Given::Other);
        let both = r#"["angry 140 g @tof.wav=one","ночь 90 d#.wav=two"]"#;
        for id in ["document", "loose"] {
            click(&view, id);
            assert_eq!(next(), Given::Files);
            wait("the files", || ask(&view, &format!("picked.{id}")) == both);
        }
        assert_eq!(ask(&view, "picked.photos ?? 0"), "0");
        std::fs::write(&files[0], "changed").unwrap();
        click(&view, "document");
        assert_eq!(next(), Given::Gone);

        // another chat with the same window
        whatsapp.show(Some("+5511900000000")).unwrap();
        assert_eq!(whatsapp.page(), Page::Loading);
        wait("the other chat", || whatsapp.page() == Page::Chats);
        assert_eq!(ask(&view, "location.search"), "\"?phone=5511900000000\"");

        // the sign-in is there after the window closed, and gone after a disconnect
        whatsapp.close();
        wait("the end", || *ended.lock().unwrap() == 1);
        assert_eq!(
            (whatsapp.page(), state()),
            (Page::Closed, json!("connected"))
        );
        whatsapp.show(None).unwrap();
        wait("the chats again", || whatsapp.page() == Page::Chats);
        let start = Instant::now();
        whatsapp.disconnect();
        println!("disconnected after {:?}", start.elapsed());
        assert_eq!(state(), "disconnected");
        assert!(!root.join("profile").exists());
        whatsapp.show(None).unwrap();
        wait("the QR code again", || whatsapp.page() == Page::Code);
        assert_eq!(state(), "waiting");
        whatsapp.disconnect();
    });
}

/// Only until the QR code: nobody signs in, nothing is sent.
#[test]
fn whatsapp_shows_its_code() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_owned();
    with_app(move |app| {
        let whatsapp = Window::new(
            app.clone(),
            Url::parse(HOME).unwrap(),
            root.join("profile"),
            root.join("state.json"),
            || {},
        );
        let start = Instant::now();
        whatsapp.show(None).unwrap();
        wait("the QR code", || whatsapp.page() == Page::Code);
        println!("QR code after {:?}", start.elapsed());
        let view = app.get_webview_window(LABEL).unwrap();
        println!(
            "{} {}",
            ask(&view, "location.href"),
            ask(&view, "document.title")
        );
        println!("{}", ask(&view, "navigator.userAgent"));
        whatsapp.disconnect();
    });
}
