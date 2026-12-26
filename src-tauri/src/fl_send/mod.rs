//! FL Studio straight to 1CE: export a project, let Ygor check the details, then upload it to the
//! Library, a pack or a Pitch draft. Every step is saved, so closing the app or losing the
//! internet never repeats a beat, a pack, a link or a draft.
mod cloud;
mod export;
mod job;
mod send;
mod stems_zip;
#[cfg(test)]
mod tests;

use crate::{
    connected_apps::busy_error,
    desktop_upload::{
        studio_access, StudioAccess, SIGN_IN, SIGN_IN_AGAIN, STUDIO_STARTING as STUDIO,
    },
    render::{
        finalize::{self, AttemptAudio, Request, ReviewedKey},
        jobs::{self, ExportInput, ExportJob, ExportState},
    },
};
use cloud::Fail;
use job::{Destination, Job, Key, Kind, Project, Shared, State};
use reqwest::{Method, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tauri::{async_runtime::block_on, AppHandle, Manager};

const CONTACT: &str = "/api/app/pitch-contato";
const LINK: &str = "/api/app/pitch-link";
const TURN: &str = "Waiting for another export to finish";

/// The rest of the app, as the two workers see it. Tests put a stand-in here.
trait Outside: Send + Sync {
    /// The sign-in of the Studio. `old`: a token that 1CE refused.
    fn access(&self, old: Option<&str>) -> Result<StudioAccess, String>;
    fn studio(&self, route: &str, body: &Value) -> Result<Value, Fail>;
    fn signed_url(&self) -> fn(&str) -> Result<Url, String>;

    fn exporting(&self) -> bool;
    fn start_export(&self, job: &Job) -> Result<(), String>;
    fn rows(&self) -> Vec<ExportJob>;
    fn cancel_export(&self);

    fn audio(&self, attempt: &Path) -> Result<Vec<AttemptAudio>, String>;
    /// The key of the local delivery, and whether it finished.
    fn delivery(&self, attempt: &Path) -> Option<(ReviewedKey, bool)>;
    fn detected_key(&self, attempt: &Path) -> Option<(String, String)>;
    fn deliver(&self, request: Request) -> Result<(), String>;
}

struct App(AppHandle);
impl Outside for App {
    fn access(&self, old: Option<&str>) -> Result<StudioAccess, String> {
        block_on(studio_access(&self.0, old))
    }
    fn studio(&self, route: &str, body: &Value) -> Result<Value, Fail> {
        block_on(studio(&self.0, Method::POST, route, Some(body)))
    }
    fn signed_url(&self) -> fn(&str) -> Result<Url, String> {
        crate::desktop_upload::storage_url
    }
    fn exporting(&self) -> bool {
        crate::audio_queue::busy() || self.0.state::<ExportState>().snapshot().1
    }
    fn start_export(&self, job: &Job) -> Result<(), String> {
        let project = job.project.clone();
        jobs::start_export(
            self.0.clone(),
            self.0.state::<ExportState>(),
            vec![ExportInput::new(
                project.folder,
                project.expected_file,
                project.title,
            )],
            "both".into(),
            job.stems,
            job.template.clone(),
        )
    }
    fn rows(&self) -> Vec<ExportJob> {
        self.0.state::<ExportState>().snapshot().0
    }
    fn cancel_export(&self) {
        self.0.state::<ExportState>().request_cancel()
    }
    fn audio(&self, attempt: &Path) -> Result<Vec<AttemptAudio>, String> {
        finalize::attempt_audio(attempt)
    }
    fn delivery(&self, attempt: &Path) -> Option<(ReviewedKey, bool)> {
        finalize::attempt_delivery(attempt)
    }
    fn detected_key(&self, attempt: &Path) -> Option<(String, String)> {
        finalize::attempt_detected_key(attempt)
    }
    fn deliver(&self, request: Request) -> Result<(), String> {
        let config = crate::render::get_export_config(self.0.clone())?;
        finalize::deliver_attempt(&config, &self.0.state::<ExportState>(), request).map(|_| ())
    }
}

/// Asks the Studio on this computer, with the key that only this app has.
async fn studio(
    app: &AppHandle,
    method: Method,
    route: &str,
    body: Option<&Value>,
) -> Result<Value, Fail> {
    let key = crate::studio::local_token(app).ok_or_else(studio_starting)?;
    let port = crate::studio::PORT;
    let mut request = crate::desktop_upload::local_client()
        .map_err(Fail::later)?
        .request(method, format!("http://127.0.0.1:{port}{route}"))
        .header("X-Studio-Token", key);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.map_err(|_| Fail::later(STUDIO))?;
    let status = response.status().as_u16();
    let bytes = response.bytes().await.map_err(|_| Fail::later(STUDIO))?;
    studio_answer(status, serde_json::from_slice(&bytes).unwrap_or_default())
}

/// Right after the app opens, the Studio needs a few seconds: a send that goes
/// on by itself looks again soon and not after the wait for a lost connection.
fn studio_starting() -> Fail {
    Fail::Later {
        message: STUDIO.into(),
        after: Some(5),
    }
}

fn studio_answer(status: u16, body: Value) -> Result<Value, Fail> {
    let text = |field: &str| body.get(field).and_then(Value::as_str);
    let reason = text("erro").unwrap_or("Pitch did not answer as expected.");
    match status {
        200 => Ok(body),
        404 | 409 if text("codigo") == Some("contact") => Err(Fail::destination(reason)),
        401 | 409 => Err(Fail::stop(SIGN_IN)),
        429 | 502 | 503 => Err(Fail::later(reason)),
        _ => Err(Fail::stop(reason)),
    }
}

/// Checks the person of a Pitch destination and finds the name to show.
async fn labelled(app: &AppHandle, mut to: Destination) -> Result<Destination, String> {
    if let Some(contact) = &to.contact {
        let body = json!({ "contato": contact });
        let person = studio(app, Method::POST, CONTACT, Some(&body)).await;
        let person = person.map_err(Fail::text)?;
        let text = |field: &str| {
            person
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        to.label = Some(match text("nome").trim() {
            "" => format!("@{}", text("ig")),
            name => name.to_owned(),
        });
    } else if let Some(id) = &to.pack_id {
        // only a name: without internet the send still starts
        let lists = studio(app, Method::GET, "/api/pitch/itens", None).await;
        let title = lists.ok().and_then(|lists| {
            let packs = lists.get("packs")?.as_array()?;
            let id = Some(id.as_str());
            let pack = packs
                .iter()
                .find(|p| p.get("id").and_then(Value::as_str) == id)?;
            Some(pack.get("title")?.as_str()?.to_owned())
        });
        to.label = title.or(to.label);
    }
    Ok(to)
}
async fn chosen(app: &AppHandle, to: Option<Destination>) -> Result<Option<Destination>, String> {
    match to {
        Some(to) => labelled(app, to.checked()?).await.map(Some),
        None => Ok(None),
    }
}

#[derive(Default)]
pub struct FlSends(Arc<Shared>);

/// Loads the saved sends and starts the two workers: one exports, one uploads.
pub fn start(app: &AppHandle) {
    let shared = app.state::<FlSends>().0.clone();
    let Ok(data) = app.path().app_data_dir() else {
        return;
    };
    if shared.load(data.join("fl-sends")).is_err() {
        return;
    }
    let (jobs, outside) = (shared.clone(), App(app.clone()));
    let _ = std::thread::Builder::new()
        .name("1ce-fl-export".into())
        .spawn(move || export::run(&jobs, &outside));
    let outside = App(app.clone());
    let _ = std::thread::Builder::new()
        .name("1ce-fl-send".into())
        .spawn(move || send::run(&shared, &outside));
}

#[tauri::command]
pub(crate) async fn fl_send_start(
    app: AppHandle,
    project: Project,
    stems: bool,
    template: String,
    destination: Destination,
) -> Result<Value, String> {
    let destination = destination.checked()?;
    crate::render::preview_export_plan(
        app.clone(),
        project.folder.clone(),
        project.expected_file.clone(),
        "both".into(),
        stems,
    )?;
    let file = Path::new(&project.folder).join(&project.expected_file);
    let bpm = crate::flp_metadata::read_flp_tempo(&file)
        .map_err(|_| "FL Studio could not read this project file.")?
        .bpm;
    // found now, not after a long render
    if crate::naming::confirmed_title(&project.title, Some(bpm), "Cm", &template)?.bpm_conflict {
        return Err(
            "The BPM in the title is not the BPM of the project. Fix it and try again.".into(),
        );
    }
    let destination = labelled(&app, destination).await?;
    let job = Job::new(project, stems, template, destination, bpm)?;
    Ok(app.state::<FlSends>().0.add(job)?.view())
}

fn views(shared: &Shared) -> Value {
    json!({"jobs": shared.list().iter().map(Job::view).collect::<Vec<_>>()})
}

#[tauri::command(async)]
pub(crate) fn fl_send_list(state: tauri::State<FlSends>) -> Value {
    views(&state.0)
}

#[tauri::command(async)]
pub(crate) fn fl_send_title(
    state: tauri::State<FlSends>,
    id: String,
    name: String,
    bpm: f64,
    key: Key,
) -> Result<Value, String> {
    let job = state.0.get(&id)?;
    let title = job.with_details(name, bpm, key)?.title(&job.template)?;
    Ok(json!({ "title": title }))
}

#[tauri::command]
pub(crate) async fn fl_send_confirm(
    app: AppHandle,
    id: String,
    name: String,
    bpm: f64,
    key: Key,
    destination: Option<Destination>,
) -> Result<Value, String> {
    let destination = chosen(&app, destination).await?;
    let change = |job: &mut Job| job.confirm(name, bpm, key, destination);
    Ok(app.state::<FlSends>().0.change(&id, change)?.view())
}

#[tauri::command]
pub(crate) async fn fl_send_retry(
    app: AppHandle,
    id: String,
    destination: Option<Destination>,
) -> Result<Value, String> {
    let destination = chosen(&app, destination).await?;
    let change = |job: &mut Job| job.retry(destination);
    Ok(app.state::<FlSends>().0.change(&id, change)?.view())
}

#[tauri::command(async)]
pub(crate) fn fl_send_cancel(state: tauri::State<FlSends>, id: String) -> Result<Value, String> {
    let job = state.0.change(&id, Job::cancel)?;
    if job.state == State::Cancelled {
        state.0.forget_zip(&id);
    }
    Ok(job.view())
}

#[tauri::command(async)]
pub(crate) fn fl_send_remove(state: tauri::State<FlSends>, id: String) -> Result<Value, String> {
    state.0.remove(&id)?;
    Ok(views(&state.0))
}
