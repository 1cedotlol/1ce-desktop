//! The WhatsApp window: the official WhatsApp Web with its own sign-in on this PC. The app asks
//! the page only one thing, whether it shows the QR code or the chats, and gives it WAV files
//! when the person clicks "Document". It never types, never presses Send and never reads a chat.
use crate::job_store::{write_json, Refused};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};
use tauri::{
    webview::{NewWindowResponse, PageLoadEvent},
    AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

/// No capability names this label, so the page cannot call any command of the app.
pub(super) const LABEL: &str = "whatsapp";
pub(super) const HOME: &str = "https://web.whatsapp.com/";
const PROBE: &str = "document.querySelector('#pane-side, #side') ? 'chats' \
    : document.querySelector('[data-ref] canvas, canvas[aria-label]') ? 'code' : 'loading'";
const NOT_OPEN: &str = "The WhatsApp window could not open on this PC. Try again.";
const CLOSING: &str = "WhatsApp is still closing on this PC. Try again in a few seconds.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Closed,
    Loading,
    /// The QR code: nobody is signed in.
    Code,
    Chats,
}

/// The files that "Document" gets, with the size that each one must still have.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Offer(pub(super) Vec<(PathBuf, u64)>);

/// What came of a click on an attach button in WhatsApp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Given {
    Files,
    /// "Photos & videos" or another button that would change the files. It got nothing.
    Other,
    /// WhatsApp did not take the files.
    Refused,
    /// A file is not there anymore, or changed.
    Gone,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Known {
    #[default]
    Nobody,
    Connected,
    /// It was connected, and WhatsApp showed the QR code again.
    Expired,
}
/// What the app remembers about the sign-in, which itself is in the profile folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Login {
    known: Known,
    /// The person disconnected, but the profile could not be deleted yet.
    forget: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    pub(super) state: &'static str,
    window_open: bool,
    message: &'static str,
    code: Option<&'static str>,
}

#[derive(Default)]
struct Shown {
    page: Page,
    /// The window goes to another address: what the old page says does not count anymore.
    leaving: Option<Instant>,
    /// The chat that the QR code made the page forget.
    chat: Option<Url>,
    offer: Option<Offer>,
    given: Option<Given>,
    broken: bool,
    login: Login,
}
type Shared = Arc<Mutex<Shown>>;
fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(|error| error.into_inner())
}

impl Shown {
    fn leave(&mut self) {
        self.page = Page::Loading;
        self.leaving = Some(Instant::now());
    }
    /// A new page started to load.
    fn turned(&mut self) {
        self.page = Page::Loading;
        self.leaving = None;
    }
    /// What the page says it shows. Gives back the address to open again after the QR code.
    fn seen(&mut self, page: Page) -> Option<Url> {
        let leaving = self.leaving;
        if leaving.is_some_and(|since| since.elapsed() < Duration::from_secs(10)) {
            return None;
        }
        self.leaving = None;
        match (self.page, page) {
            // parts of the page come and go; only a new page or the QR code ends the chats
            (Page::Closed, _) | (Page::Chats, Page::Loading) => return None,
            (Page::Code, Page::Chats) => {
                if let Some(chat) = self.chat.take() {
                    self.login.known = Known::Connected;
                    self.leave();
                    return Some(chat);
                }
            }
            _ => {}
        }
        self.page = page;
        match page {
            Page::Chats => {
                self.login.known = Known::Connected;
                self.chat = None;
            }
            Page::Code if self.login.known == Known::Connected => {
                self.login.known = Known::Expired;
            }
            _ => {}
        }
        None
    }
    fn closed(&mut self) {
        self.page = Page::Closed;
        self.leaving = None;
        self.chat = None;
        self.offer = None;
        self.given = None;
    }

    fn status(&self) -> Status {
        let (state, message) = match (self.login.known, self.page) {
            _ if !cfg!(windows) => ("unavailable", "WhatsApp is available on Windows."),
            _ if self.broken => ("unavailable", NOT_OPEN),
            (Known::Connected, Page::Loading) => ("connected", "WhatsApp is loading"),
            (Known::Connected, _) => ("connected", "Connected on this PC"),
            (Known::Expired, _) => ("expired", "WhatsApp signed out on this PC. Connect again."),
            (Known::Nobody, Page::Closed) => ("disconnected", "Not connected"),
            (Known::Nobody, Page::Code) => ("waiting", "Scan the QR code with your phone"),
            (Known::Nobody, _) => ("waiting", "WhatsApp is loading"),
        };
        Status {
            state,
            window_open: self.page != Page::Closed,
            message,
            code: (state == "unavailable").then_some("whatsapp_unavailable"),
        }
    }
}

/// The window may show WhatsApp and nothing else.
fn allowed(home: &Url, url: &Url) -> bool {
    let whatsapp = |host: &str| host == "whatsapp.com" || host.ends_with(".whatsapp.com");
    url.origin() == home.origin() || url.scheme() == "https" && url.host_str().is_some_and(whatsapp)
}
/// A link that somebody sent in a chat belongs in the browser.
fn elsewhere(url: &Url) {
    if matches!(url.scheme(), "https" | "http") {
        let _ = crate::desktop_upload::shell_open(url.as_str());
    }
}

pub(super) struct Window {
    app: AppHandle,
    home: Url,
    /// The sign-in of WhatsApp Web: only this folder has it.
    profile: PathBuf,
    /// What the app remembers about it.
    file: PathBuf,
    shown: Shared,
    /// One change of the window at a time.
    changing: Mutex<()>,
    /// Runs after the window closed: nothing reads the files anymore.
    after: Box<dyn Fn() + Send + Sync>,
}
impl Window {
    pub(super) fn new(
        app: AppHandle,
        home: Url,
        profile: PathBuf,
        file: PathBuf,
        after: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        let login = std::fs::read(&file).ok();
        let login = login.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let window = Arc::new(Window {
            app,
            home,
            profile,
            file,
            shown: Arc::default(),
            changing: Mutex::default(),
            after: Box::new(after),
        });
        lock(&window.shown).login = login.unwrap_or_default();
        window
    }

    pub(super) fn status(&self) -> Status {
        lock(&self.shown).status()
    }
    pub(super) fn page(&self) -> Page {
        lock(&self.shown).page
    }
    fn window(&self) -> Option<WebviewWindow> {
        self.app.get_webview_window(LABEL)
    }
    fn save(&self, login: Login) {
        let folder = self.file.parent().map(std::fs::create_dir_all);
        if folder.is_some_and(|made| made.is_ok()) {
            let _ = write_json(&self.file, &login);
        }
    }

    /// Opens the window or brings it to the front, on the chat with this number.
    pub(super) fn show(self: &Arc<Self>, phone: Option<&str>) -> Result<(), Refused> {
        let _one = lock(&self.changing);
        let expired = {
            let mut shown = lock(&self.shown);
            // the person starts over: from here it waits for the QR code again
            let expired = shown.login.known == Known::Expired;
            if expired {
                shown.login.known = Known::Nobody;
            }
            expired.then_some(shown.login)
        };
        if let Some(login) = expired {
            self.save(login);
        }
        let chat = phone.map(|phone| {
            let mut chat = self.home.clone();
            chat.set_path("/send");
            let digits = phone.trim_start_matches('+');
            chat.query_pairs_mut().append_pair("phone", digits);
            chat
        });
        let unavailable = |_| Refused::new("whatsapp_unavailable", NOT_OPEN);
        if let Some(window) = self.window() {
            if let Some(chat) = chat {
                {
                    let mut shown = lock(&self.shown);
                    shown.leave();
                    shown.chat = Some(chat.clone());
                }
                window.navigate(chat).map_err(unavailable)?;
            }
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            return Ok(());
        }
        if lock(&self.shown).login.forget && !self.delete_profile() {
            return Err(Refused::new("whatsapp_unavailable", CLOSING));
        }
        let opened = self.open(chat);
        lock(&self.shown).broken = opened.is_err();
        opened.map_err(unavailable)
    }

    fn open(self: &Arc<Self>, chat: Option<Url>) -> tauri::Result<()> {
        let address = chat.clone().unwrap_or_else(|| self.home.clone());
        let (home, shown) = (self.home.clone(), self.shown.clone());
        let window = WebviewWindowBuilder::new(&self.app, LABEL, WebviewUrl::External(address))
            .title("WhatsApp - 1CE Desktop")
            .inner_size(1100.0, 780.0)
            .min_inner_size(700.0, 500.0)
            .center()
            .visible(!cfg!(test))
            .data_directory(self.profile.clone())
            // the page takes files that the person drags into a chat
            .disable_drag_drop_handler()
            .on_navigation(move |url| allowed(&home, url))
            .on_new_window(|url, _| {
                elsewhere(&url);
                NewWindowResponse::Deny
            })
            .on_page_load(move |_, load| {
                if load.event() == PageLoadEvent::Started {
                    lock(&shown).turned();
                }
            })
            .build()?;
        {
            let mut shown = lock(&self.shown);
            shown.page = Page::Loading;
            shown.chat = chat;
        }
        let open = Arc::new(AtomicBool::new(true));
        let (shown, still) = (self.shown.clone(), open.clone());
        window.on_window_event(move |event| {
            if let WindowEvent::Destroyed = event {
                still.store(false, Ordering::Release);
                lock(&shown).closed();
            }
        });
        #[cfg(windows)]
        chooser::listen(&window, self.shown.clone())?;
        let me = self.clone();
        let _ = std::thread::Builder::new()
            .name("1ce-whatsapp-page".into())
            .spawn(move || me.watch(&window, &open));
        Ok(())
    }

    /// Asks the page what it shows, until the window closes.
    fn watch(&self, window: &WebviewWindow, open: &AtomicBool) {
        while open.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(500));
            let (answer, answered) = mpsc::channel();
            let asked = window.eval_with_callback(PROBE, move |page| {
                let _ = answer.send(page);
            });
            if asked.is_err() {
                continue;
            }
            let page = match answered.recv_timeout(Duration::from_secs(5)).as_deref() {
                Ok("\"chats\"") => Page::Chats,
                Ok("\"code\"") => Page::Code,
                Ok("\"loading\"") => Page::Loading,
                _ => continue,
            };
            let (before, after, again) = {
                let mut shown = lock(&self.shown);
                let before = shown.login;
                let again = shown.seen(page);
                (before, shown.login, again)
            };
            if before != after {
                self.save(after);
            }
            if let Some(chat) = again {
                let _ = window.navigate(chat);
            }
        }
        (self.after)();
    }

    /// From now on "Document" gets these files, or the usual file window for `None`.
    pub(super) fn offer(&self, offer: Option<Offer>) {
        let on = offer.is_some();
        {
            let mut shown = lock(&self.shown);
            shown.given = None;
            shown.offer = offer;
        }
        #[cfg(windows)]
        if let Some(window) = self.window() {
            chooser::take(&window, on);
        }
        #[cfg(not(windows))]
        let _ = on;
    }
    pub(super) fn given(&self) -> Option<Given> {
        lock(&self.shown).given.take()
    }

    pub(super) fn close(&self) {
        let _one = lock(&self.changing);
        self.shut();
    }
    fn shut(&self) {
        let Some(window) = self.window() else {
            return;
        };
        let _ = window.destroy();
        for _ in 0..50 {
            if self.page() == Page::Closed && self.window().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Closes the window and deletes the sign-in from this PC.
    pub(super) fn disconnect(&self) {
        let _one = lock(&self.changing);
        let forget = Login {
            known: Known::Nobody,
            forget: true,
        };
        self.shut();
        lock(&self.shown).login = forget;
        self.save(forget);
        self.delete_profile();
    }
    /// The browser engine lets go of its files a few seconds after the window closed.
    fn delete_profile(&self) -> bool {
        for wait in 0..20 {
            std::thread::sleep(Duration::from_millis(if wait == 0 { 0 } else { 500 }));
            if deleted(&self.profile) {
                lock(&self.shown).login.forget = false;
                self.save(Login::default());
                return true;
            }
        }
        false
    }
    /// The rest of a disconnect that the end of the app cut short.
    pub(super) fn tidy(&self) {
        let _one = lock(&self.changing);
        if lock(&self.shown).login.forget && self.window().is_none() {
            self.delete_profile();
        }
    }
}
fn deleted(folder: &Path) -> bool {
    match std::fs::remove_dir_all(folder) {
        Err(error) => error.kind() == ErrorKind::NotFound,
        Ok(()) => true,
    }
}

/// The file window of the page, taken over while a send waits for "Document".
#[cfg(windows)]
mod chooser {
    use super::*;
    use serde_json::{json, Value};
    use webview2_com::{
        take_pwstr, CallDevToolsProtocolMethodCompletedHandler,
        DevToolsProtocolEventReceivedEventHandler, Microsoft::Web::WebView2::Win32::ICoreWebView2,
    };
    use windows_core::{w, HSTRING, PWSTR};

    /// `then` gets `None` when the engine refuses.
    pub(super) fn call(
        page: &ICoreWebView2,
        method: &str,
        parameters: &Value,
        then: impl FnOnce(Option<Value>) + 'static,
    ) -> windows_core::Result<()> {
        let done = Box::new(move |status: windows_core::Result<()>, answer: String| {
            then(
                status
                    .ok()
                    .and_then(|()| serde_json::from_str(&answer).ok()),
            );
            Ok(())
        });
        let done = CallDevToolsProtocolMethodCompletedHandler::create(done);
        let parameters = HSTRING::from(parameters.to_string());
        unsafe { page.CallDevToolsProtocolMethod(&HSTRING::from(method), &parameters, &done) }
    }

    pub(super) fn listen(window: &WebviewWindow, shown: Shared) -> tauri::Result<()> {
        window.with_webview(move |view| {
            let listening = || unsafe {
                let page = view.controller().CoreWebView2()?;
                let opened = page.GetDevToolsProtocolEventReceiver(w!("Page.fileChooserOpened"))?;
                let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(
                    move |page, event| {
                        let (Some(page), Some(event)) = (page, event) else {
                            return Ok(());
                        };
                        let mut text = PWSTR::null();
                        event.ParameterObjectAsJson(&mut text)?;
                        let event = serde_json::from_str(&take_pwstr(text)).unwrap_or_default();
                        clicked(&page, &event, &shown)
                    },
                ));
                opened.add_DevToolsProtocolEventReceived(&handler, &mut 0)?;
                call(&page, "Page.enable", &json!({}), |_| {})
            };
            let _: windows_core::Result<()> = listening();
        })
    }
    pub(super) fn take(window: &WebviewWindow, on: bool) {
        let _ = window.with_webview(move |view| {
            if let Ok(page) = unsafe { view.controller().CoreWebView2() } {
                let method = "Page.setInterceptFileChooserDialog";
                let _ = call(&page, method, &json!({ "enabled": on }), |_| {});
            }
        });
    }

    /// "Document" takes every kind of file. The others name the kinds that they convert.
    pub(super) fn every_kind(node: &Value) -> bool {
        let list = node.pointer("/node/attributes").and_then(Value::as_array);
        let Some(list) = list else { return false };
        let mut pairs = list
            .chunks(2)
            .filter_map(|pair| Some((pair[0].as_str()?, pair.get(1)?)));
        let accept = pairs.find(|(name, _)| name.eq_ignore_ascii_case("accept"));
        let accept = accept.and_then(|(_, value)| value.as_str());
        matches!(accept.unwrap_or_default().trim(), "" | "*" | "*/*")
    }

    /// An attach button of WhatsApp asks for files.
    fn clicked(page: &ICoreWebView2, event: &Value, shown: &Shared) -> windows_core::Result<()> {
        let Some(offer) = lock(shown).offer.clone() else {
            return Ok(());
        };
        let input = event["backendNodeId"].clone();
        let (owner, shown) = (page.clone(), shown.clone());
        call(
            page,
            "DOM.describeNode",
            &json!({ "backendNodeId": input }),
            move |node| {
                let same = |(path, size): &(PathBuf, u64)| {
                    std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.len() == *size)
                };
                let given = |given| {
                    let mut shown = lock(&shown);
                    if shown.offer.is_some() {
                        shown.given = Some(given);
                    }
                };
                if !node.is_some_and(|node| every_kind(&node)) {
                    return given(Given::Other);
                }
                if !offer.0.iter().all(same) {
                    return given(Given::Gone);
                }
                let files: Vec<_> = offer.0.iter().map(|(path, _)| path).collect();
                let files = json!({ "files": files, "backendNodeId": input });
                let shown = shown.clone();
                let _ = call(&owner, "DOM.setFileInputFiles", &files, move |taken| {
                    let mut shown = lock(&shown);
                    if shown.offer.is_some() {
                        let taken = taken.is_some();
                        shown.given = Some(if taken { Given::Files } else { Given::Refused });
                    }
                });
            },
        )
    }
}

/// Runs a script as if the person clicked: a page may open a file window only then.
#[cfg(all(test, windows, feature = "live-tests"))]
pub(super) fn gesture(window: &WebviewWindow, script: &str) {
    let script = serde_json::json!({ "expression": script, "userGesture": true });
    window
        .with_webview(move |view| {
            let page = unsafe { view.controller().CoreWebView2() }.unwrap();
            chooser::call(&page, "Runtime.evaluate", &script, |_| {}).unwrap();
        })
        .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(page: Page, known: Known) -> Shown {
        Shown {
            page,
            login: Login {
                known,
                forget: false,
            },
            ..Shown::default()
        }
    }

    #[test]
    fn stays_on_whatsapp() {
        let home = Url::parse(HOME).unwrap();
        for url in [
            HOME,
            "https://web.whatsapp.com/send?phone=5511",
            "https://www.whatsapp.com/",
        ] {
            assert!(allowed(&home, &Url::parse(url).unwrap()), "{url}");
        }
        for url in [
            "http://web.whatsapp.com/",
            "https://web.whatsapp.com.example.com/",
            "https://notwhatsapp.com/",
            "https://example.com/web.whatsapp.com",
            "http://127.0.0.1:8795/",
            "http://tauri.localhost/",
            "file:///C:/Windows/",
            "javascript:alert(1)",
            "data:text/html,x",
        ] {
            assert!(!allowed(&home, &Url::parse(url).unwrap()), "{url}");
        }
    }

    #[test]
    fn says_who_is_connected() {
        let state = |shown: &Shown| shown.status().state;
        let mut first = shown(Page::Loading, Known::Nobody);
        assert_eq!(state(&first), "waiting");
        first.seen(Page::Code);
        assert_eq!(first.status().message, "Scan the QR code with your phone");
        first.seen(Page::Loading);
        assert_eq!(state(&first), "waiting");
        first.seen(Page::Chats);
        assert_eq!(state(&first), "connected");
        first.closed();
        assert_eq!(state(&first), "connected");
        assert!(!first.status().window_open);

        // later WhatsApp asks for the QR code again
        first.page = Page::Loading;
        first.seen(Page::Code);
        assert_eq!(state(&first), "expired");
        first.closed();
        assert_eq!(state(&first), "expired");
        assert_eq!(state(&shown(Page::Closed, Known::Nobody)), "disconnected");
    }

    #[test]
    fn opens_the_chat_again_after_the_code() {
        let chat = Url::parse("https://web.whatsapp.com/send?phone=5511").unwrap();
        let mut page = shown(Page::Loading, Known::Nobody);
        page.chat = Some(chat.clone());
        assert_eq!(page.seen(Page::Code), None);
        assert_eq!(page.seen(Page::Chats), Some(chat.clone()));
        // not ready until the chat is there: the old page may still answer
        assert_eq!((page.page, page.seen(Page::Chats)), (Page::Loading, None));
        assert_eq!(page.page, Page::Loading);
        page.turned();
        assert_eq!(page.seen(Page::Chats), None);
        assert_eq!(page.page, Page::Chats);
        // a part of the page that is missing for a moment changes nothing
        page.seen(Page::Loading);
        assert_eq!(page.page, Page::Chats);

        // without the QR code, once is enough
        let mut page = shown(Page::Loading, Known::Connected);
        page.chat = Some(chat);
        assert_eq!(page.seen(Page::Chats), None);
        assert_eq!(page.page, Page::Chats);
    }

    #[cfg(windows)]
    #[test]
    fn only_document_takes_every_kind_of_file() {
        let node = |attributes: &[&str]| {
            chooser::every_kind(&serde_json::json!({"node": {"attributes": attributes}}))
        };
        assert!(node(&["type", "file", "multiple", "", "accept", "*"]));
        assert!(node(&["type", "file"]));
        assert!(!node(&["accept", "image/*,video/mp4", "type", "file"]));
        assert!(!node(&["accept", "audio/*"]));
        assert!(!chooser::every_kind(&serde_json::Value::Null));
    }
}
