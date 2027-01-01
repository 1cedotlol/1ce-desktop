//! WhatsApp inside the app: the official WhatsApp Web in its own window, a small list of
//! contacts, and sends that carry only WAV files. The person presses Send; the app never does.
mod contacts;
#[cfg(all(test, windows, feature = "live-tests"))]
mod live_tests;
mod send;
#[cfg(test)]
mod tests;
mod window;
mod work;

use crate::{
    beat_wav::files::Wavs,
    desktop_upload::StudioAccess,
    fl_send::cloud::SignIn,
    job_store::{Refused, Store, Stored},
    work::Kind,
};
use contacts::{Contact, Contacts};
use reqwest::Url;
use send::{Send, State};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, OnceLock},
};
use tauri::{
    async_runtime::{block_on, spawn_blocking},
    AppHandle, Manager,
};
use window::{Given, Offer, Page, Status, Window};

type Sends = Store<Send>;
const MOST: usize = 30;

/// The rest of the app, as the worker sees it. Tests put a stand-in here.
trait Outside: SignIn + std::marker::Send + Sync {
    fn wavs(&self) -> Result<Wavs, Refused>;
    /// The folder with one folder of files per send.
    fn folders(&self) -> Result<PathBuf, Refused>;
    fn page(&self) -> Page;
    /// Opens the window or brings it to the front, on the chat with this number.
    fn show(&self, phone: Option<&str>) -> Result<(), Refused>;
    /// What "Document" gets from now on.
    fn offer(&self, offer: Option<Offer>);
    fn given(&self) -> Option<Given>;
}

struct App {
    app: AppHandle,
    window: Arc<Window>,
}
impl SignIn for App {
    fn access(&self, old: Option<&str>) -> Result<StudioAccess, String> {
        self.app.access(old)
    }
    fn signed_url(&self) -> fn(&str) -> Result<Url, String> {
        self.app.signed_url()
    }
}
impl Outside for App {
    fn wavs(&self) -> Result<Wavs, Refused> {
        crate::beat_wav::wavs()
    }
    fn folders(&self) -> Result<PathBuf, Refused> {
        folders()
    }
    fn page(&self) -> Page {
        self.window.page()
    }
    fn show(&self, phone: Option<&str>) -> Result<(), Refused> {
        self.window.show(phone)
    }
    fn offer(&self, offer: Option<Offer>) {
        self.window.offer(offer)
    }
    fn given(&self) -> Option<Given> {
        self.window.given()
    }
}
/// Next to the saved WAV files, so that a send takes no space for the ones that are there.
fn folders() -> Result<PathBuf, Refused> {
    Ok(crate::beat_wav::wavs()?.0.with_file_name("sends"))
}

struct Parts {
    sends: Arc<Sends>,
    contacts: Contacts,
    outside: App,
}
#[derive(Default)]
pub struct WhatsApp(OnceLock<Arc<Parts>>);
impl WhatsApp {
    fn parts(&self) -> Result<Arc<Parts>, Refused> {
        let early = "WhatsApp is not ready on this PC yet. Try again.";
        let parts = self.0.get().cloned();
        parts.ok_or_else(|| Refused::new("whatsapp_unavailable", early))
    }
}

/// Loads the contacts and the sends, and starts the worker. The window opens only on request.
pub fn start(app: &AppHandle) {
    let (Ok(data), Ok(local)) = (app.path().app_data_dir(), app.path().app_local_data_dir()) else {
        return;
    };
    let Ok(home) = Url::parse(window::HOME) else {
        return;
    };
    let sends = Arc::new(Sends::default());
    let kept = sends.load(data.join("whatsapp-sends")).is_ok();
    let own = data.join("whatsapp");
    let swept = sends.clone();
    let window = Window::new(
        app.clone(),
        home,
        local.join("whatsapp"),
        own.join("state.json"),
        move || sweep(&swept, folders()),
    );
    let outside = App {
        app: app.clone(),
        window: window.clone(),
    };
    let parts = Arc::new(Parts {
        sends: sends.clone(),
        contacts: Contacts::new(own.join("contacts.json")),
        outside,
    });
    let _ = app.state::<WhatsApp>().0.set(parts.clone());
    let _ = std::thread::Builder::new()
        .name("1ce-whatsapp".into())
        .spawn(move || {
            window.tidy();
            if kept {
                sweep(&parts.sends, folders());
                work::run(&parts.sends, &parts.outside);
            }
        });
}

/// Deletes the file copies of the sends that ended. Only while the window is closed: WhatsApp
/// reads the files until the last byte left.
fn sweep(sends: &Sends, folders: Result<PathBuf, Refused>) {
    let list = sends.list();
    let needed = |id: &str| {
        let send = list.iter().find(|send| send.id == id);
        send.is_some_and(|send| !matches!(send.state, State::Done | State::Cancelled))
    };
    let found = folders.map(std::fs::read_dir);
    let Ok(Ok(found)) = found else { return };
    for folder in found.flatten() {
        let name = folder.file_name();
        let ours = name
            .to_str()
            .filter(|id| crate::connected_apps::uuid_shape(id));
        if ours.is_some_and(|id| !needed(id)) {
            let _ = std::fs::remove_dir_all(folder.path());
        }
    }
}

fn tidy(sends: &Sends, outside: &dyn Outside) {
    if outside.page() == Page::Closed {
        sweep(sends, outside.folders());
    }
}

/// Who gets the files.
#[derive(Default)]
struct To {
    contact: Option<String>,
    phone: Option<String>,
}
fn begin(
    sends: &Sends,
    contacts: &Contacts,
    outside: &dyn Outside,
    mut beats: Vec<String>,
    to: To,
    again: bool,
) -> Result<Value, Refused> {
    let mut once = std::collections::HashSet::new();
    beats.retain(|beat| once.insert(beat.clone()));
    match beats.len() {
        1..=MOST => {}
        0 => return Err(Refused::new("nothing_needed", "Choose at least one beat.")),
        _ => return Err(Refused::new("too_many", "Choose up to 30 beats at a time.")),
    }
    let contact = match (to.contact, to.phone) {
        (Some(id), _) => Some(contacts.get(&id)?),
        (None, Some(phone)) => Some(contacts.with(contacts::phone(&phone)?)?),
        (None, None) => None,
    };
    let list = sends.list();
    let mut draft = Send::new(contact, Vec::new())?;
    let open = list.iter().find(|send| !send.ended());
    if let Some(busy) = open.and_then(|open| draft.clash(open)) {
        return Err(busy);
    }
    if let Some(contact) = draft.contact.as_ref().filter(|_| !again) {
        let before = list
            .iter()
            .filter(|send| send.state == State::Done && send.phone() == Some(&contact.phone));
        let before: Vec<_> = before.flat_map(|send| &send.files).collect();
        let sent = |beat: &&String| before.iter().any(|file| file.beat_id == **beat);
        let twice: Vec<_> = beats.iter().filter(sent).cloned().collect();
        if !twice.is_empty() {
            let error = match twice.len() {
                1 => format!("You already sent this beat to {}.", contact.name),
                many => format!(
                    "You already sent {many} of these beats to {}.",
                    contact.name
                ),
            };
            return Err(Refused {
                beats: twice,
                ..Refused::new("already_sent", error)
            });
        }
    }
    draft.files = work::look(outside, &beats)?;
    Ok(sends.add(draft)?.view())
}

fn again(sends: &Sends, outside: &dyn Outside, id: &str) -> Result<Value, Refused> {
    let send = sends.get(id)?;
    if !send.can_retry() {
        return Err(Refused::new(
            "not_now",
            "There is nothing to try again here.",
        ));
    }
    let list = sends.list();
    let open = list.iter().find(|other| !other.ended());
    if let Some(busy) = open.and_then(|open| send.clash(open)) {
        return Err(busy);
    }
    let beats: Vec<_> = send.files.iter().map(|file| file.beat_id.clone()).collect();
    let files = work::look(outside, &beats)?;
    // a file that is not the WAV of the beat anymore must not go out again
    let folder = outside.folders()?.join(id);
    for old in &send.files {
        let same = |new: &send::File| {
            (&new.name, new.size, new.online) == (&old.name, old.size, old.online)
        };
        if !files.iter().any(same) {
            let _ = std::fs::remove_file(folder.join(&old.name));
        }
    }
    Ok(sends.change(id, |send| send.retry(files))?.view())
}

fn open(sends: &Sends, outside: &dyn Outside, id: &str) -> Result<Value, Refused> {
    let send = sends.get(id)?;
    if !send.can_open() {
        return Err(Refused::new("not_now", "This send has no open chat."));
    }
    // opening the chat again would throw away the files that wait there
    let keep = send.state == State::Attached && outside.page() == Page::Chats;
    outside.show(send.phone().filter(|_| !keep))?;
    Ok(sends.get(id)?.view())
}

/// The folder with the files of a send, when all of them are there.
fn folder(sends: &Sends, outside: &dyn Outside, id: &str) -> Result<(PathBuf, Send), Refused> {
    let send = sends.get(id)?;
    if !send.can_files() {
        let early = "The WAV files of this send are not ready.";
        return Err(Refused::new("not_now", early));
    }
    let folder = outside.folders()?.join(id);
    let whole = |file: &send::File| work::intact(&folder.join(&file.name), file.size);
    if !send.files.iter().all(whole) {
        let gone = "The WAV files of this send were moved or changed.";
        return Err(Refused::new("file_gone", gone));
    }
    Ok((folder, send))
}

/// The person ended it: "Document" gives the usual file window again.
fn end(
    sends: &Sends,
    outside: &dyn Outside,
    id: &str,
    edit: impl FnOnce(&mut Send) -> Result<(), Refused>,
) -> Result<Value, Refused> {
    let was_open = !sends.get(id)?.ended();
    let send = sends.change(id, edit)?;
    if was_open {
        outside.offer(None);
    }
    tidy(sends, outside);
    Ok(send.view())
}

fn views(sends: &Sends) -> Vec<Value> {
    sends.list().iter().map(Send::view).collect()
}

/// The window, the files and 1CE take a while: away from the threads of the screen.
async fn slowly<T: Serialize + std::marker::Send + 'static>(
    app: AppHandle,
    work: impl FnOnce(&Parts) -> Result<T, Refused> + std::marker::Send + 'static,
) -> Result<T, Refused> {
    let parts = app.state::<WhatsApp>().parts()?;
    let done = spawn_blocking(move || work(&parts)).await;
    done.unwrap_or_else(|_| Err(Refused::new("failed", "This did not work. Try again.")))
}

/// The same for what opens the window or a send. Refused while the app is about to close.
async fn opening<T: Serialize + std::marker::Send + 'static>(
    app: AppHandle,
    work: impl FnOnce(&Parts) -> Result<T, Refused> + std::marker::Send + 'static,
) -> Result<T, Refused> {
    let running = crate::work::begin(Kind::Busy).map_err(|error| Refused::new("busy", error))?;
    slowly(app, move |parts| {
        let _running = running;
        work(parts)
    })
    .await
}

/// What would be lost here if the app closed now.
pub(crate) fn open_now(app: &AppHandle) -> Option<Kind> {
    let parts = app.state::<WhatsApp>().parts().ok()?;
    let open = parts.sends.list().into_iter().find(|send| !send.ended());
    match open.map(|send| send.state) {
        Some(State::Preparing) => Some(Kind::Download),
        Some(_) => Some(Kind::WhatsAppSend),
        None => (parts.outside.page() != Page::Closed).then_some(Kind::WhatsAppWindow),
    }
}

#[tauri::command]
pub(crate) async fn whatsapp_status(app: AppHandle) -> Result<Status, Refused> {
    slowly(app, |parts| Ok(parts.outside.window.status())).await
}
#[tauri::command]
pub(crate) async fn whatsapp_connect(app: AppHandle) -> Result<Status, Refused> {
    opening(app, |parts| {
        parts.outside.window.show(None)?;
        Ok(parts.outside.window.status())
    })
    .await
}
#[tauri::command]
pub(crate) async fn whatsapp_close(app: AppHandle) -> Result<Status, Refused> {
    slowly(app, |parts| {
        parts.outside.window.close();
        Ok(parts.outside.window.status())
    })
    .await
}
#[tauri::command]
pub(crate) async fn whatsapp_disconnect(app: AppHandle) -> Result<Status, Refused> {
    slowly(app, |parts| {
        parts.outside.window.disconnect();
        Ok(parts.outside.window.status())
    })
    .await
}

#[tauri::command]
pub(crate) async fn whatsapp_contacts(
    app: AppHandle,
    query: Option<String>,
) -> Result<Value, Refused> {
    slowly(app, move |parts| {
        let contacts = parts.contacts.list(&query.unwrap_or_default())?;
        Ok(json!({ "contacts": contacts }))
    })
    .await
}
#[tauri::command]
pub(crate) async fn whatsapp_contact_save(
    app: AppHandle,
    id: Option<String>,
    name: String,
    phone: String,
) -> Result<Contact, Refused> {
    slowly(app, move |parts| {
        parts.contacts.save(id.as_deref(), &name, &phone)
    })
    .await
}
#[tauri::command]
pub(crate) async fn whatsapp_contact_remove(app: AppHandle, id: String) -> Result<Value, Refused> {
    slowly(app, move |parts| {
        Ok(json!({ "contacts": parts.contacts.remove(&id)? }))
    })
    .await
}

#[tauri::command]
pub(crate) async fn whatsapp_send_start(
    app: AppHandle,
    beat_ids: Vec<String>,
    contact_id: Option<String>,
    phone: Option<String>,
    again: Option<bool>,
) -> Result<Value, Refused> {
    opening(app, move |parts| {
        let to = To {
            contact: contact_id,
            phone,
        };
        let again = again.unwrap_or(false);
        begin(
            &parts.sends,
            &parts.contacts,
            &parts.outside,
            beat_ids,
            to,
            again,
        )
    })
    .await
}
#[tauri::command]
pub(crate) async fn whatsapp_send_list(app: AppHandle) -> Result<Value, Refused> {
    slowly(app, |parts| {
        let connection = parts.outside.window.status();
        Ok(json!({"sends": views(&parts.sends), "connection": connection}))
    })
    .await
}
#[tauri::command]
pub(crate) async fn whatsapp_send_open(app: AppHandle, id: String) -> Result<Value, Refused> {
    opening(app, move |parts| open(&parts.sends, &parts.outside, &id)).await
}
#[tauri::command]
pub(crate) async fn whatsapp_send_files(app: AppHandle, id: String) -> Result<Value, Refused> {
    slowly(app, move |parts| {
        let (folder, send) = folder(&parts.sends, &parts.outside, &id)?;
        if crate::desktop_upload::shell_open(&folder) {
            Ok(send.view())
        } else {
            Err(Refused::new("disk", "Could not open the folder."))
        }
    })
    .await
}
#[tauri::command]
pub(crate) async fn whatsapp_send_done(app: AppHandle, id: String) -> Result<Value, Refused> {
    slowly(app, move |parts| {
        end(&parts.sends, &parts.outside, &id, Send::done)
    })
    .await
}
#[tauri::command]
pub(crate) async fn whatsapp_send_retry(app: AppHandle, id: String) -> Result<Value, Refused> {
    opening(app, move |parts| again(&parts.sends, &parts.outside, &id)).await
}
#[tauri::command]
pub(crate) async fn whatsapp_send_cancel(app: AppHandle, id: String) -> Result<Value, Refused> {
    slowly(app, move |parts| {
        end(&parts.sends, &parts.outside, &id, Send::cancel)
    })
    .await
}
#[tauri::command]
pub(crate) async fn whatsapp_send_remove(app: AppHandle, id: String) -> Result<Value, Refused> {
    slowly(app, move |parts| {
        parts.sends.remove(&id)?;
        tidy(&parts.sends, &parts.outside);
        Ok(json!({ "sends": views(&parts.sends) }))
    })
    .await
}
