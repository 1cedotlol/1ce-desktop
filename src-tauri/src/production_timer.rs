use crate::{safe_file, work};
use chrono::{Datelike, Local, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tauri::{
    menu::MenuBuilder,
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, State, WebviewUrl,
    WebviewWindowBuilder,
};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

const TIMER_WINDOW: &str = "production-timer";
const TIMER_TRAY: &str = "production-timer";
// Whole pixels at 100, 125, 150 and 175% scale, so the card border is never cut.
const TIMER_SIZE: (f64, f64) = (320.0, 160.0);
const SHOW_TASKS: &str = "show-tasks";
const OPEN_DESKTOP: &str = "open-desktop";
const QUIT_DESKTOP: &str = "quit-desktop";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionSession {
    id: String,
    kind: String,
    local_date: String,
    started_at: i64,
    finished_at: i64,
    active_seconds: u64,
    status: String,
    source: String,
    note: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActiveTimer {
    id: String,
    kind: Option<String>,
    local_date: String,
    started_at: i64,
    active_seconds: u64,
    running: bool,
    last_checkpoint: i64,
    interrupted: bool,
    #[serde(default)]
    pending_finish_at: Option<i64>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimerStore {
    enabled: bool,
    active: Option<ActiveTimer>,
    sessions: Vec<ProductionSession>,
    next_id: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayTotal {
    date: String,
    beat_seconds: u64,
    loop_seconds: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerSnapshot {
    enabled: bool,
    active: Option<ActiveTimer>,
    sessions: Vec<ProductionSession>,
    today: DayTotal,
    week: Vec<DayTotal>,
    beat_average_seconds: u64,
    beat_average_days: usize,
    loop_average_seconds: u64,
    loop_average_days: usize,
}

/// While it records, the time goes to the disk at this pace. Everything else is saved at once.
const SAVE_EVERY: Duration = Duration::from_secs(5);

/// The timer file and what is in it.
struct Disk {
    path: PathBuf,
    written: Mutex<Written>,
}
#[derive(Default)]
struct Written {
    /// The history was read and is in use. Before that, nothing may be written over it.
    read: bool,
    bytes: Vec<u8>,
    at: Option<Instant>,
}

impl Disk {
    fn written(&self) -> MutexGuard<'_, Written> {
        self.written.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn load(&self) -> Result<TimerStore, String> {
        let saved = safe_file::load::<TimerStore>(&self.path, "timer")?;
        let mut store = saved.unwrap_or_default();
        if let Some(active) = store.active.as_mut() {
            if active.running {
                active.running = false;
                active.interrupted = true;
            }
        }
        Ok(store)
    }

    fn save(&self, store: &TimerStore, wait: Duration) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
        let mut written = self.written();
        if !written.read {
            return Err("Another program is using the timer history. Try again.".into());
        }
        if written.bytes != bytes {
            safe_file::save_bytes(&self.path, &bytes, wait).map_err(|e| e.to_string())?;
            written.bytes = bytes;
            written.at = Some(Instant::now());
        }
        Ok(())
    }

    /// What the worker does every second. It does not wait for a file in use: it tries again.
    fn tick(&self, store: &mut TimerStore) {
        checkpoint(store);
        let recording = store.active.as_ref().is_some_and(|active| active.running);
        let recent = self.written().at.is_some_and(|at| at.elapsed() < SAVE_EVERY);
        if !(recording && recent) {
            let _ = self.save(store, Duration::ZERO);
        }
    }
}

pub struct ProductionTimerState {
    store: Arc<Mutex<TimerStore>>,
    tray: Mutex<Option<TrayIcon>>,
    disk: Arc<Disk>,
}

impl ProductionTimerState {
    pub fn load(app: &AppHandle) -> Result<Self, String> {
        let directory = app.path().app_data_dir().map_err(|e| e.to_string())?;
        let disk = Disk {
            path: directory.join("production-timer.json"),
            written: Mutex::default(),
        };
        // a history in use by another program does not stop the app: the worker reads it later
        let store = disk.load();
        disk.written().read = store.is_ok();
        let store = store.unwrap_or_default();
        let _ = disk.save(&store, safe_file::WAIT);
        Ok(Self {
            store: Arc::new(Mutex::new(store)),
            tray: Mutex::new(None),
            disk: Arc::new(disk),
        })
    }

    fn save_locked(&self, store: &TimerStore) -> Result<(), String> {
        self.disk.save(store, safe_file::WAIT)
    }
}

fn now() -> i64 {
    Utc::now().timestamp()
}
fn local_date() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}
fn validate_kind(kind: &str) -> Result<(), String> {
    if matches!(kind, "beat" | "loop" | "mix") {
        Ok(())
    } else {
        Err("Kind must be beat, loop or mix".into())
    }
}
fn checkpoint_at(store: &mut TimerStore, current: i64) {
    if let Some(active) = store.active.as_mut() {
        if active.running {
            let elapsed = current.saturating_sub(active.last_checkpoint);
            if elapsed > 5 {
                active.running = false;
                active.interrupted = true;
                active.last_checkpoint = current;
                return;
            }
            active.active_seconds = active.active_seconds.saturating_add(elapsed as u64);
            active.last_checkpoint = current;
        }
    }
}
fn checkpoint(store: &mut TimerStore) {
    checkpoint_at(store, now());
}

fn week_start(date: NaiveDate) -> NaiveDate {
    date - chrono::Duration::days(date.weekday().num_days_from_monday() as i64)
}

fn snapshot(store: &TimerStore) -> TimerSnapshot {
    let today_date = Local::now().date_naive();
    let start = week_start(today_date);
    let mut totals = BTreeMap::<String, (u64, u64)>::new();
    for offset in 0..7 {
        totals.insert(
            (start + chrono::Duration::days(offset))
                .format("%Y-%m-%d")
                .to_string(),
            (0, 0),
        );
    }
    for session in &store.sessions {
        if let Some(total) = totals.get_mut(&session.local_date) {
            if session.kind == "beat" {
                total.0 += session.active_seconds;
            }
            if session.kind == "loop" {
                total.1 += session.active_seconds;
            }
        }
    }
    if let Some(active) = &store.active {
        if let Some(total) = totals.get_mut(&active.local_date) {
            if active.kind.as_deref() == Some("beat") {
                total.0 += active.active_seconds;
            }
            if active.kind.as_deref() == Some("loop") {
                total.1 += active.active_seconds;
            }
        }
    }
    let week: Vec<_> = totals
        .into_iter()
        .map(|(date, (beat_seconds, loop_seconds))| DayTotal {
            date,
            beat_seconds,
            loop_seconds,
        })
        .collect();
    let beat_days: Vec<_> = week.iter().filter(|day| day.beat_seconds > 0).collect();
    let loop_days: Vec<_> = week.iter().filter(|day| day.loop_seconds > 0).collect();
    let today_key = today_date.format("%Y-%m-%d").to_string();
    let today = week
        .iter()
        .find(|day| day.date == today_key)
        .map(|day| DayTotal {
            date: day.date.clone(),
            beat_seconds: day.beat_seconds,
            loop_seconds: day.loop_seconds,
        })
        .unwrap_or(DayTotal {
            date: today_key,
            beat_seconds: 0,
            loop_seconds: 0,
        });
    TimerSnapshot {
        enabled: store.enabled,
        active: store.active.clone(),
        sessions: store.sessions.clone(),
        today,
        beat_average_seconds: if beat_days.is_empty() {
            0
        } else {
            beat_days.iter().map(|d| d.beat_seconds).sum::<u64>() / beat_days.len() as u64
        },
        beat_average_days: beat_days.len(),
        loop_average_seconds: if loop_days.is_empty() {
            0
        } else {
            loop_days.iter().map(|d| d.loop_seconds).sum::<u64>() / loop_days.len() as u64
        },
        loop_average_days: loop_days.len(),
        week,
    }
}

fn timer_window(app: &AppHandle) -> Result<tauri::WebviewWindow, String> {
    if let Some(window) = app.get_webview_window(TIMER_WINDOW) {
        return Ok(window);
    }
    let window = WebviewWindowBuilder::new(
        app,
        TIMER_WINDOW,
        WebviewUrl::App("index.html?view=timer".into()),
    )
    .title("1CE Time Tracker")
    .inner_size(TIMER_SIZE.0, TIMER_SIZE.1)
    .min_inner_size(TIMER_SIZE.0, TIMER_SIZE.1)
    .max_inner_size(TIMER_SIZE.0, TIMER_SIZE.1)
    .decorations(false)
    // The card draws its own rounded corners: an opaque window, or the border Windows adds
    // with the shadow, would show square corners behind them.
    .transparent(true)
    .shadow(false)
    .resizable(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .visible(false)
    .build()
    .map_err(|e| e.to_string())?;
    let target = window.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = target.hide();
        }
    });
    Ok(window)
}

fn fit_to_monitor(
    app: &AppHandle,
    anchor: PhysicalPosition<f64>,
    logical_width: f64,
    logical_height: f64,
) -> PhysicalPosition<i32> {
    let monitors = app.available_monitors().unwrap_or_default();
    let monitor = monitors
        .iter()
        .find(|monitor| {
            let p = monitor.position();
            let s = monitor.size();
            anchor.x >= p.x as f64
                && anchor.x < (p.x + s.width as i32) as f64
                && anchor.y >= p.y as f64
                && anchor.y < (p.y + s.height as i32) as f64
        })
        .or_else(|| monitors.first());
    let Some(monitor) = monitor else {
        return PhysicalPosition::new(
            anchor.x as i32 - logical_width as i32,
            anchor.y as i32 - logical_height as i32,
        );
    };
    let work = monitor.work_area();
    let scale = monitor.scale_factor();
    let size = PhysicalSize::new(
        (logical_width * scale).round() as u32 + 2,
        (logical_height * scale).round() as u32 + 2,
    );
    let monitor_right = monitor.position().x + monitor.size().width as i32;
    let work_right = work.position.x + work.size.width as i32;
    let work_bottom = work.position.y + work.size.height as i32;
    let (preferred_x, preferred_y) = if work_right < monitor_right {
        (
            work_right - size.width as i32 - 8,
            anchor.y as i32 - size.height as i32 / 2,
        )
    } else if work.position.x > monitor.position().x {
        (
            work.position.x + 8,
            anchor.y as i32 - size.height as i32 / 2,
        )
    } else if work.position.y > monitor.position().y {
        (anchor.x as i32 - size.width as i32 / 2, work.position.y + 8)
    } else {
        (
            anchor.x as i32 - size.width as i32 / 2,
            work_bottom - size.height as i32 - 8,
        )
    };
    let max_x = work.position.x + work.size.width.saturating_sub(size.width) as i32;
    let max_y = work.position.y + work.size.height.saturating_sub(size.height) as i32;
    PhysicalPosition::new(
        preferred_x.clamp(work.position.x, max_x),
        preferred_y.clamp(work.position.y, max_y),
    )
}

fn show_window(app: &AppHandle, anchor: PhysicalPosition<f64>) -> Result<(), String> {
    let window = timer_window(app)?;
    let inner = window.inner_size().map_err(|e| e.to_string())?;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    window
        .set_position(fit_to_monitor(
            app,
            anchor,
            inner.width as f64 / scale,
            inner.height as f64 / scale,
        ))
        .map_err(|e| e.to_string())?;
    window.show().map_err(|e| e.to_string())?;
    crate::task_overlay::keep_off_taskbar(&window);
    window.set_focus().map_err(|e| e.to_string())
}

pub fn show_after_main_hidden(app: AppHandle, anchor: PhysicalPosition<f64>) {
    tauri::async_runtime::spawn(async move {
        let _ = show_window(&app, anchor);
    });
}

fn toggle_window(app: &AppHandle, anchor: PhysicalPosition<f64>) -> Result<(), String> {
    let window = timer_window(app)?;
    if window.is_visible().map_err(|e| e.to_string())? {
        window.hide().map_err(|e| e.to_string())?;
    } else {
        show_window(app, anchor)?;
    }
    Ok(())
}

pub fn sync_tray(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<ProductionTimerState>();
    let enabled = state.store.lock().map_err(|_| "Timer lock failed")?.enabled;
    let mut tray = state.tray.lock().map_err(|_| "Tray lock failed")?;
    if tray.is_none() {
        let app_handle = app.clone();
        let menu = MenuBuilder::new(app)
            .text(OPEN_DESKTOP, "Open 1CE Desktop")
            .text(SHOW_TASKS, "Show Tasks")
            .text(QUIT_DESKTOP, "Quit 1CE Desktop")
            .build()
            .map_err(|e| e.to_string())?;
        let icon = app
            .default_window_icon()
            .cloned()
            .ok_or("Application icon unavailable")?;
        *tray = Some(
            TrayIconBuilder::with_id(TIMER_TRAY)
                .icon(icon)
                .tooltip("1CE Desktop")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    OPEN_DESKTOP => crate::show_main_window(app),
                    SHOW_TASKS => {
                        let _ = crate::task_overlay::show_collapsed(app);
                    }
                    QUIT_DESKTOP => {
                        checkpoint_now(app);
                        if session_running(app) {
                            let handle = app.clone();
                            app.dialog()
                                .message("A recording is in progress. Quit 1CE Desktop?")
                                .title("Quit 1CE Desktop")
                                .buttons(MessageDialogButtons::OkCancel)
                                .show(move |confirmed| {
                                    if confirmed {
                                        checkpoint_now(&handle);
                                        handle.exit(0);
                                    }
                                });
                        } else {
                            app.exit(0);
                        }
                    }
                    _ => {}
                })
                .on_tray_icon_event(move |_tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        position,
                        ..
                    } = event
                    {
                        let app = app_handle.clone();
                        tauri::async_runtime::spawn(async move {
                            if is_enabled(&app) {
                                let _ = toggle_window(&app, position);
                            } else {
                                crate::show_main_window(&app);
                            }
                        });
                    }
                })
                .build(app)
                .map_err(|e| e.to_string())?,
        );
    }
    if !enabled {
        if let Some(window) = app.get_webview_window(TIMER_WINDOW) {
            let _ = window.hide();
        }
    }
    Ok(())
}

/// An app that ends at once leaves its icon in the tray, so an update hides it first.
pub(crate) fn show_tray(app: &AppHandle, visible: bool) {
    let state = app.state::<ProductionTimerState>();
    let tray = state.tray.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(tray) = tray.as_ref() {
        let _ = tray.set_visible(visible);
    }
}

/// The time is counting, so closing the app would lose some of it. A paused timer stays on disk.
pub(crate) fn is_recording(app: &AppHandle) -> bool {
    let state = app.state::<ProductionTimerState>();
    let store = state.store.lock().unwrap_or_else(|error| error.into_inner());
    store.active.as_ref().is_some_and(|active| active.running)
}

fn session_running(app: &AppHandle) -> bool {
    let state = app.state::<ProductionTimerState>();
    state.store.lock().is_ok_and(|store| {
        store
            .active
            .as_ref()
            .is_some_and(|active| active.pending_finish_at.is_none())
    })
}

pub fn is_enabled(app: &AppHandle) -> bool {
    let state = app.state::<ProductionTimerState>();
    state.store.lock().is_ok_and(|store| store.enabled)
}

pub fn start_checkpoint_worker(app: &AppHandle) {
    let state = app.state::<ProductionTimerState>();
    let store = Arc::clone(&state.store);
    let disk = Arc::clone(&state.disk);
    let app = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        let late = match disk.written().read {
            true => None,
            false => disk.load().ok(),
        };
        let Ok(mut value) = store.lock() else {
            continue;
        };
        if let Some(late) = late {
            *value = late;
            disk.written().read = true;
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                let _ = sync_tray(&handle);
            });
        }
        disk.tick(&mut value);
    });
}

pub fn checkpoint_now(app: &AppHandle) {
    let state = app.state::<ProductionTimerState>();
    let Ok(mut store) = state.store.lock() else {
        return;
    };
    checkpoint(&mut store);
    let _ = state.save_locked(&store);
}

#[tauri::command]
pub fn production_timer_snapshot(
    state: State<'_, ProductionTimerState>,
) -> Result<TimerSnapshot, String> {
    // the worker saves the running time
    let mut store = state.store.lock().map_err(|_| "Timer lock failed")?;
    checkpoint(&mut store);
    Ok(snapshot(&store))
}

#[tauri::command]
pub fn set_production_timer_enabled(
    app: AppHandle,
    state: State<'_, ProductionTimerState>,
    enabled: bool,
) -> Result<TimerSnapshot, String> {
    {
        let mut store = state.store.lock().map_err(|_| "Timer lock failed")?;
        checkpoint(&mut store);
        store.enabled = enabled;
        if !enabled {
            if let Some(active) = store.active.as_mut() {
                active.running = false;
            }
        }
        state.save_locked(&store)?;
    }
    sync_tray(&app)?;
    production_timer_snapshot(state)
}

#[tauri::command]
pub fn production_timer_start(
    state: State<'_, ProductionTimerState>,
) -> Result<TimerSnapshot, String> {
    let _running = work::begin(work::Kind::Busy)?;
    let mut store = state.store.lock().map_err(|_| "Timer lock failed")?;
    if store.active.is_some() {
        return Err("Finish the current timer before starting another".into());
    }
    let current = now();
    store.next_id += 1;
    store.active = Some(ActiveTimer {
        id: format!("timer-{}-{}", current, store.next_id),
        kind: None,
        local_date: local_date(),
        started_at: current,
        active_seconds: 0,
        running: true,
        last_checkpoint: current,
        interrupted: false,
        pending_finish_at: None,
    });
    state.save_locked(&store)?;
    Ok(snapshot(&store))
}

#[tauri::command]
pub fn production_timer_pause(
    state: State<'_, ProductionTimerState>,
) -> Result<TimerSnapshot, String> {
    let mut store = state.store.lock().map_err(|_| "Timer lock failed")?;
    checkpoint(&mut store);
    let active = store.active.as_mut().ok_or("No active timer")?;
    active.running = false;
    state.save_locked(&store)?;
    Ok(snapshot(&store))
}

#[tauri::command]
pub fn production_timer_resume(
    state: State<'_, ProductionTimerState>,
) -> Result<TimerSnapshot, String> {
    let _running = work::begin(work::Kind::Busy)?;
    let mut store = state.store.lock().map_err(|_| "Timer lock failed")?;
    let active = store.active.as_mut().ok_or("No active timer")?;
    resume_at(active, now())?;
    state.save_locked(&store)?;
    Ok(snapshot(&store))
}

fn resume_at(active: &mut ActiveTimer, current: i64) -> Result<(), String> {
    if active.pending_finish_at.is_some() {
        return Err("Choose the production type to save this session".into());
    }
    active.running = true;
    active.last_checkpoint = current;
    active.interrupted = false;
    Ok(())
}

#[tauri::command]
pub fn production_timer_finish(
    state: State<'_, ProductionTimerState>,
    id: String,
) -> Result<TimerSnapshot, String> {
    let mut store = state.store.lock().map_err(|_| "Timer lock failed")?;
    let mut next = store.clone();
    finish_at(&mut next, &id, now())?;
    state.save_locked(&next)?;
    *store = next;
    Ok(snapshot(&store))
}

fn finish_at(store: &mut TimerStore, id: &str, current: i64) -> Result<(), String> {
    checkpoint_at(store, current);
    let active = store
        .active
        .as_mut()
        .filter(|active| active.id == id)
        .ok_or("This timer is no longer active")?;
    active.running = false;
    active.pending_finish_at.get_or_insert(current);
    Ok(())
}

#[tauri::command]
pub fn production_timer_classify(
    state: State<'_, ProductionTimerState>,
    id: String,
    kind: String,
) -> Result<TimerSnapshot, String> {
    let mut store = state.store.lock().map_err(|_| "Timer lock failed")?;
    let mut next = store.clone();
    classify(&mut next, &id, kind)?;
    state.save_locked(&next)?;
    *store = next;
    Ok(snapshot(&store))
}

fn classify(store: &mut TimerStore, id: &str, kind: String) -> Result<(), String> {
    validate_kind(&kind)?;
    let finished_at = store
        .active
        .as_ref()
        .filter(|active| active.id == id)
        .and_then(|active| active.pending_finish_at)
        .ok_or("This timer is not awaiting a production type")?;
    let active = store.active.take().expect("pending timer was verified");
    store.sessions.push(ProductionSession {
        id: active.id,
        kind,
        local_date: active.local_date,
        started_at: active.started_at,
        finished_at,
        active_seconds: active.active_seconds,
        status: if active.interrupted {
            "interrupted"
        } else {
            "completed"
        }
        .into(),
        source: "timer".into(),
        note: None,
    });
    Ok(())
}

#[tauri::command]
pub fn production_timer_add_manual(
    state: State<'_, ProductionTimerState>,
    kind: String,
    local_date: String,
    active_seconds: u64,
    note: Option<String>,
) -> Result<TimerSnapshot, String> {
    validate_kind(&kind)?;
    NaiveDate::parse_from_str(&local_date, "%Y-%m-%d").map_err(|_| "Use a valid local date")?;
    if active_seconds == 0 {
        return Err("Minutes must be greater than zero".into());
    }
    let mut store = state.store.lock().map_err(|_| "Timer lock failed")?;
    store.next_id += 1;
    let next_id = store.next_id;
    let noon = Local
        .from_local_datetime(
            &NaiveDate::parse_from_str(&local_date, "%Y-%m-%d")
                .unwrap()
                .and_hms_opt(12, 0, 0)
                .unwrap(),
        )
        .single()
        .ok_or("Invalid local date")?
        .timestamp();
    store.sessions.push(ProductionSession {
        id: format!("manual-{}-{}", noon, next_id),
        kind,
        local_date,
        started_at: noon,
        finished_at: noon,
        active_seconds,
        status: "completed".into(),
        source: "manual".into(),
        note,
    });
    state.save_locked(&store)?;
    Ok(snapshot(&store))
}

#[tauri::command]
pub fn production_timer_update(
    state: State<'_, ProductionTimerState>,
    id: String,
    kind: String,
    local_date: String,
    active_seconds: u64,
    note: Option<String>,
) -> Result<TimerSnapshot, String> {
    validate_kind(&kind)?;
    NaiveDate::parse_from_str(&local_date, "%Y-%m-%d").map_err(|_| "Use a valid local date")?;
    if active_seconds == 0 {
        return Err("Minutes must be greater than zero".into());
    }
    let mut store = state.store.lock().map_err(|_| "Timer lock failed")?;
    let session = store
        .sessions
        .iter_mut()
        .find(|item| item.id == id)
        .ok_or("Session not found")?;
    session.kind = kind;
    session.local_date = local_date;
    session.active_seconds = active_seconds;
    session.note = note;
    state.save_locked(&store)?;
    Ok(snapshot(&store))
}

#[tauri::command]
pub fn production_timer_delete(
    state: State<'_, ProductionTimerState>,
    id: String,
) -> Result<TimerSnapshot, String> {
    let mut store = state.store.lock().map_err(|_| "Timer lock failed")?;
    let before = store.sessions.len();
    store.sessions.retain(|item| item.id != id);
    if before == store.sessions.len() {
        return Err("Session not found".into());
    }
    state.save_locked(&store)?;
    Ok(snapshot(&store))
}

#[tauri::command]
pub fn production_timer_hide(app: AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(TIMER_WINDOW) {
        window.hide().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn production_timer_set_queue_mode(app: AppHandle, enabled: bool) -> Result<(), String> {
    let window = timer_window(&app)?;
    let (width, height) = if enabled {
        (190.0, 320.0)
    } else {
        TIMER_SIZE
    };
    let position = window.outer_position().map_err(|e| e.to_string())?;
    let size = window.inner_size().map_err(|e| e.to_string())?;
    let anchor = PhysicalPosition::new(
        (position.x as f64 + size.width as f64 / 2.0) as f64,
        (position.y as f64 + size.height as f64 / 2.0) as f64,
    );
    let logical_size = LogicalSize::new(width, height);
    window
        .set_min_size(None::<LogicalSize<f64>>)
        .map_err(|e| e.to_string())?;
    window
        .set_max_size(None::<LogicalSize<f64>>)
        .map_err(|e| e.to_string())?;
    window.set_size(logical_size).map_err(|e| e.to_string())?;
    window
        .set_min_size(Some(logical_size))
        .map_err(|e| e.to_string())?;
    window
        .set_max_size(Some(logical_size))
        .map_err(|e| e.to_string())?;
    window
        .set_position(fit_to_monitor(&app, anchor, width, height))
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn production_timer_open_history(app: AppHandle) -> Result<(), String> {
    let main = app
        .get_webview_window("main")
        .ok_or("Main window unavailable")?;
    if !crate::studio::showing(&app) {
        // The Studio is still starting (or failed): it opens on the Timer tab once ready.
        return crate::studio::open_view(&app, "timer");
    }
    main.show().map_err(|e| e.to_string())?;
    main.set_focus().map_err(|e| e.to_string())?;
    main.emit("open-production-history", ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn production_timer_show(app: AppHandle) -> Result<(), String> {
    let main = app
        .get_webview_window("main")
        .ok_or("Main window unavailable")?;
    let position = main.outer_position().map_err(|e| e.to_string())?;
    let size = main.outer_size().map_err(|e| e.to_string())?;
    show_window(
        &app,
        PhysicalPosition::new(
            (position.x + size.width as i32) as f64,
            (position.y + size.height as i32) as f64,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn session(date: &str, kind: &str, seconds: u64) -> ProductionSession {
        ProductionSession {
            id: format!("{date}-{kind}-{seconds}"),
            kind: kind.into(),
            local_date: date.into(),
            started_at: 0,
            finished_at: 0,
            active_seconds: seconds,
            status: "completed".into(),
            source: "manual".into(),
            note: None,
        }
    }
    #[test]
    fn weekly_average_uses_only_days_with_records() {
        let start = week_start(Local::now().date_naive());
        let d0 = start.format("%Y-%m-%d").to_string();
        let d1 = (start + chrono::Duration::days(1))
            .format("%Y-%m-%d")
            .to_string();
        let store = TimerStore {
            sessions: vec![
                session(&d0, "beat", 600),
                session(&d0, "beat", 300),
                session(&d1, "beat", 900),
                session(&d1, "loop", 1200),
            ],
            ..Default::default()
        };
        let value = snapshot(&store);
        assert_eq!(value.beat_average_days, 2);
        assert_eq!(value.beat_average_seconds, 900);
        assert_eq!(value.loop_average_days, 1);
        assert_eq!(value.loop_average_seconds, 1200);
    }
    fn disk(folder: &tempfile::TempDir) -> Disk {
        Disk {
            path: folder.path().join("production-timer.json"),
            written: Mutex::default(),
        }
    }
    fn recording() -> TimerStore {
        let started = now() - 60;
        TimerStore {
            enabled: true,
            active: Some(ActiveTimer {
                id: "active".into(),
                kind: Some("beat".into()),
                local_date: local_date(),
                started_at: started,
                active_seconds: 60,
                running: true,
                last_checkpoint: now(),
                interrupted: false,
                pending_finish_at: None,
            }),
            sessions: vec![session("2026-11-09", "beat", 600)],
            next_id: 2,
        }
    }
    #[test]
    fn a_damaged_history_comes_back_and_the_running_time_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        let before = disk(&folder);
        before.written().read = true;
        before.save(&recording(), Duration::ZERO).unwrap();
        // the power went out: the file has the right size and only zeros
        let size = std::fs::read(&before.path).unwrap().len();
        std::fs::write(&before.path, vec![0; size]).unwrap();
        let store = disk(&folder).load().unwrap();
        assert!(store.enabled);
        assert_eq!(store.sessions.len(), 1);
        let active = store.active.unwrap();
        assert_eq!((active.active_seconds, active.running, active.interrupted), (60, false, true));
        assert_eq!(crate::notices::list(&folder.path().join("notices")).len(), 1);
    }
    #[test]
    fn an_unread_history_is_never_written_over() {
        let folder = tempfile::tempdir().unwrap();
        let unread = disk(&folder);
        std::fs::write(&unread.path, "the history that could not be read yet").unwrap();
        assert!(unread.save(&TimerStore::default(), Duration::ZERO).is_err());
        unread.tick(&mut TimerStore::default());
        let kept = std::fs::read_to_string(&unread.path).unwrap();
        assert_eq!(kept, "the history that could not be read yet");
    }
    #[test]
    fn the_worker_writes_every_few_seconds_and_a_pause_at_once() {
        let folder = tempfile::tempdir().unwrap();
        let disk = disk(&folder);
        disk.written().read = true;
        let saved = || safe_file::load::<TimerStore>(&disk.path, "timer").unwrap();
        let seconds = |store: Option<TimerStore>| store.unwrap().active.unwrap().active_seconds;
        let mut store = recording();
        disk.tick(&mut store);
        assert_eq!(seconds(saved()), 60);
        store.active.as_mut().unwrap().active_seconds = 61;
        disk.tick(&mut store);
        assert_eq!(seconds(saved()), 60);
        disk.written().at = Instant::now().checked_sub(SAVE_EVERY);
        disk.tick(&mut store);
        assert!(seconds(saved()) >= 61);
        store.active.as_mut().unwrap().active_seconds = 70;
        store.active.as_mut().unwrap().running = false;
        disk.tick(&mut store);
        assert_eq!(seconds(saved()), 70);
    }
    #[test]
    fn week_starts_on_monday() {
        let monday = NaiveDate::from_ymd_opt(2026, 11, 9).unwrap();
        assert_eq!(week_start(monday + chrono::Duration::days(6)), monday);
    }
    #[test]
    fn finish_survives_reopen_and_saves_one_mix_with_the_frozen_time() {
        let mut store = TimerStore {
            active: Some(ActiveTimer {
                id: "active".into(),
                kind: None,
                local_date: "2026-11-15".into(),
                started_at: 100,
                active_seconds: 7,
                running: true,
                last_checkpoint: 107,
                interrupted: false,
                pending_finish_at: None,
            }),
            ..Default::default()
        };
        assert!(classify(&mut store, "active", "mix".into()).is_err());
        finish_at(&mut store, "active", 110).unwrap();
        assert!(store.sessions.is_empty());
        let mut reopened: TimerStore =
            serde_json::from_slice(&serde_json::to_vec(&store).unwrap()).unwrap();
        checkpoint_at(&mut reopened, 600);
        finish_at(&mut reopened, "active", 610).unwrap();
        assert!(resume_at(reopened.active.as_mut().unwrap(), 620).is_err());
        assert!(classify(&mut reopened, "stale", "beat".into()).is_err());
        assert!(classify(&mut reopened, "active", "invalid".into()).is_err());
        classify(&mut reopened, "active", "mix".into()).unwrap();
        assert!(classify(&mut reopened, "active", "loop".into()).is_err());
        assert!(reopened.active.is_none());
        assert_eq!(reopened.sessions.len(), 1);
        let saved = &reopened.sessions[0];
        assert_eq!(saved.id, "active");
        assert_eq!(saved.kind, "mix");
        assert_eq!(saved.finished_at, 110);
        assert_eq!(saved.active_seconds, 10);
    }

    #[test]
    fn legacy_paused_timer_can_resume_and_keep_its_duration() {
        let active = serde_json::from_value(serde_json::json!({
            "id": "legacy", "kind": "loop", "localDate": "2026-11-15",
            "startedAt": 100, "lastCheckpoint": 130, "activeSeconds": 30,
            "running": false, "interrupted": true
        }))
        .unwrap();
        let mut store = TimerStore {
            active: Some(active),
            ..Default::default()
        };
        let active = store.active.as_mut().unwrap();
        assert_eq!(active.kind.as_deref(), Some("loop"));
        assert!(active.pending_finish_at.is_none());
        resume_at(active, 200).unwrap();
        finish_at(&mut store, "legacy", 203).unwrap();
        classify(&mut store, "legacy", "loop".into()).unwrap();
        assert_eq!(store.sessions[0].active_seconds, 33);
        assert_eq!(store.sessions[0].status, "completed");
    }

    #[test]
    fn checkpoint_counts_short_runs_and_pauses_after_suspension() {
        let mut store = TimerStore {
            active: Some(ActiveTimer {
                id: "a".into(),
                kind: Some("beat".into()),
                local_date: "2026-11-15".into(),
                started_at: 100,
                active_seconds: 7,
                running: true,
                last_checkpoint: 100,
                interrupted: false,
                pending_finish_at: None,
            }),
            ..Default::default()
        };
        checkpoint_at(&mut store, 103);
        let active = store.active.as_ref().unwrap();
        assert_eq!(active.active_seconds, 10);
        assert!(active.running);
        checkpoint_at(&mut store, 120);
        let active = store.active.as_ref().unwrap();
        assert_eq!(active.active_seconds, 10);
        assert!(!active.running);
        assert!(active.interrupted);
    }
}
