use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf, sync::Mutex};
use tauri::{
    AppHandle, LogicalSize, Manager, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

const TASK_OVERLAY: &str = "task-overlay";
const COLLAPSED_WIDTH: f64 = 52.0;
const COLLAPSED_HEIGHT: f64 = 12.0;
const PREVIEW_WIDTH: f64 = 100.0;
const PREVIEW_HEIGHT: f64 = 24.0;
const EXPANDED_WIDTH: f64 = 210.0;
const MIN_EXPANDED_HEIGHT: f64 = 90.0;
const MAX_EXPANDED_HEIGHT: f64 = 390.0;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Anchor {
    monitor_x: i32,
    monitor_y: i32,
    fraction: f64,
}

struct Placement {
    anchor: Option<Anchor>,
    drag_origin: Option<(f64, f64)>,
    expanded: bool,
    preview: bool,
    suppress_preview: bool,
    height: f64,
}

pub struct TaskOverlayState {
    placement: Mutex<Placement>,
    path: PathBuf,
}

pub fn setup(app: &AppHandle) -> Result<(), String> {
    let directory = app.path().app_config_dir().map_err(|error| error.to_string())?;
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let path = directory.join("task-overlay.json");
    let anchor = fs::read(&path).ok().and_then(|bytes| serde_json::from_slice::<Anchor>(&bytes).ok())
        .filter(|anchor| anchor.fraction.is_finite() && (0.0..=1.0).contains(&anchor.fraction));
    app.manage(TaskOverlayState {
        placement: Mutex::new(Placement { anchor, drag_origin: None, expanded: false, preview: false, suppress_preview: false, height: 330.0 }),
        path,
    });
    let window = WebviewWindowBuilder::new(app, TASK_OVERLAY, WebviewUrl::App("index.html?view=tasks".into()))
        .title("1CE Tasks")
        .inner_size(COLLAPSED_WIDTH, COLLAPSED_HEIGHT)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focusable(true)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|error| error.to_string())?;
    keep_off_taskbar(&window);
    let target = window.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = show_collapsed(target.app_handle());
        }
    });
    place_and_show(app)?;
    #[cfg(windows)]
    outside_click::start(app.clone())?;
    Ok(())
}

fn task_overlay_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    app.get_webview_window(TASK_OVERLAY).ok_or_else(|| "Tasks tray window is unavailable".into())
}

fn place_and_show(app: &AppHandle) -> Result<(), String> {
    let window = task_overlay_window(app)?;
    let state = app.state::<TaskOverlayState>();
    let mut placement = state.placement.lock().map_err(|error| error.to_string())?;
    let monitors = app.available_monitors().map_err(|error| error.to_string())?;
    let cursor = app.cursor_position().ok();
    let monitor = placement.anchor.as_ref().and_then(|anchor| monitors.iter().find(|monitor| {
        monitor.position().x == anchor.monitor_x && monitor.position().y == anchor.monitor_y
    })).or_else(|| {
        cursor.and_then(|point| monitors.iter().find(|monitor| {
            let position = monitor.position();
            let size = monitor.size();
            point.x >= position.x as f64 && point.x < (position.x + size.width as i32) as f64
                && point.y >= position.y as f64 && point.y < (position.y + size.height as i32) as f64
        }))
    }).or_else(|| monitors.first()).ok_or("No display is available for Tasks")?;
    let work = monitor.work_area();
    let scale = monitor.scale_factor();
    let width = if placement.expanded { EXPANDED_WIDTH } else if placement.preview { PREVIEW_WIDTH } else { COLLAPSED_WIDTH }
        .min(work.size.width as f64 / scale);
    let height = if placement.expanded { placement.height } else if placement.preview { PREVIEW_HEIGHT } else { COLLAPSED_HEIGHT }
        .min(work.size.height as f64 / scale);
    let width_px = (width * scale).round() as i32;
    let fraction = placement.anchor.as_ref().map_or(0.5, |anchor| anchor.fraction);
    // Reserve the expanded width while collapsed, so opening never shifts the center.
    let half_panel = (EXPANDED_WIDTH * scale / 2.0).min(work.size.width as f64 / 2.0);
    let center = (work.position.x as f64 + work.size.width as f64 * fraction)
        .clamp(work.position.x as f64 + half_panel, work.position.x as f64 + work.size.width as f64 - half_panel);
    placement.anchor = Some(Anchor {
        monitor_x: monitor.position().x,
        monitor_y: monitor.position().y,
        fraction: (center - work.position.x as f64) / work.size.width.max(1) as f64,
    });
    let target_height_px = (height * scale).round() as u32;
    let size = window.inner_size().map_err(|error| error.to_string())?;
    if size.width != width_px as u32 || size.height != target_height_px {
        window.set_size(LogicalSize::new(width, height)).map_err(|error| error.to_string())?;
    }
    window.set_position(PhysicalPosition::new((center - width_px as f64 / 2.0).round() as i32, work.position.y))
        .map_err(|error| error.to_string())?;
    // Hover and notifications never explicitly request focus. Typing can focus by user click.
    if !window.is_visible().map_err(|error| error.to_string())? {
        window.show().map_err(|error| error.to_string())?;
        keep_off_taskbar(&window);
    }
    Ok(())
}

// Windows re-adds a taskbar button when a hidden window is shown, so the builder's
// skip_taskbar alone is not enough. A tool window never gets a taskbar or Alt+Tab entry.
pub(crate) fn keep_off_taskbar(window: &WebviewWindow) {
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
        };
        let hwnd = hwnd.0 as windows_sys::Win32::Foundation::HWND;
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let next = (style | WS_EX_TOOLWINDOW as isize) & !(WS_EX_APPWINDOW as isize);
            if next != style {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
            }
        }
    }
    let _ = window.set_skip_taskbar(true);
}

pub fn show_collapsed(app: &AppHandle) -> Result<(), String> {
    {
        let state = app.state::<TaskOverlayState>();
        let mut placement = state.placement.lock().map_err(|error| error.to_string())?;
        placement.expanded = false;
        placement.preview = false;
        placement.suppress_preview = true;
    }
    #[cfg(windows)]
    outside_click::set_expanded(false);
    use tauri::Emitter;
    task_overlay_window(app)?.emit("task-overlay-collapsed", ()).map_err(|error| error.to_string())?;
    place_and_show(app)
}

#[tauri::command]
pub fn task_overlay_set_expanded(app: AppHandle, expanded: bool, height: Option<f64>, height_only: Option<bool>) -> Result<(), String> {
    {
        let state = app.state::<TaskOverlayState>();
        let mut placement = state.placement.lock().map_err(|error| error.to_string())?;
        if height_only == Some(true) && !placement.expanded { return Ok(()); }
        placement.expanded = expanded;
        placement.preview = false;
        placement.suppress_preview = !expanded;
        if let Some(height) = height.filter(|value| value.is_finite()) {
            placement.height = height.clamp(MIN_EXPANDED_HEIGHT, MAX_EXPANDED_HEIGHT);
        }
    }
    let result = place_and_show(&app);
    #[cfg(windows)]
    if result.is_ok() { outside_click::set_expanded(expanded); }
    result
}

#[tauri::command]
pub fn task_overlay_drag(app: AppHandle, phase: String, delta_x: f64) -> Result<(), String> {
    if !delta_x.is_finite() { return Err("Invalid drag distance".into()); }
    let state = app.state::<TaskOverlayState>();
    {
        let mut placement = state.placement.lock().map_err(|error| error.to_string())?;
        let anchor = placement.anchor.clone().ok_or("Tasks position is unavailable")?;
        let monitor = app.available_monitors().map_err(|error| error.to_string())?.into_iter()
            .find(|monitor| monitor.position().x == anchor.monitor_x && monitor.position().y == anchor.monitor_y)
            .ok_or("Tasks display is unavailable")?;
        let work = monitor.work_area();
        match phase.as_str() {
            "start" => placement.drag_origin = Some((0.0, anchor.fraction)),
            "move" | "end" => {
                if let Some((start_x, start_fraction)) = placement.drag_origin {
                    placement.anchor = Some(Anchor { fraction: (start_fraction + (delta_x * monitor.scale_factor() - start_x) / work.size.width.max(1) as f64).clamp(0.0, 1.0), ..anchor });
                }
                if phase == "end" { placement.drag_origin = None; }
            }
            _ => return Err("Unsupported Tasks drag action".into()),
        }
    }
    place_and_show(&app)?;
    if phase == "end" {
        let placement = state.placement.lock().map_err(|error| error.to_string())?;
        if let Some(anchor) = &placement.anchor {
            let bytes = serde_json::to_vec(anchor).map_err(|error| error.to_string())?;
            let temporary = state.path.with_extension("json.tmp");
            fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
            fs::rename(&temporary, &state.path).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

// Observe mouse-down events without consuming them or recording input. The hook
// runs its own message loop; window operations are dispatched to the UI thread.
#[cfg(windows)]
mod outside_click {
    use super::*;
    use std::sync::{mpsc, OnceLock, atomic::{AtomicUsize, Ordering}};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW,
        TranslateMessage, UnhookWindowsHookEx, MSLLHOOKSTRUCT, MSG, WH_MOUSE_LL,
        WM_LBUTTONDOWN, WM_RBUTTONDOWN,
    };
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};

    // Odd epochs identify individual openings. Height updates keep the same epoch.
    static OPEN_EPOCH: AtomicUsize = AtomicUsize::new(0);
    fn next_epoch(current: usize, expanded: bool) -> Option<usize> {
        (expanded != (current % 2 == 1)).then(|| current.wrapping_add(1))
    }
    pub(super) fn set_expanded(value: bool) {
        let _ = OPEN_EPOCH.try_update(Ordering::AcqRel, Ordering::Acquire, |current| next_epoch(current, value));
    }
    static CLICKS: OnceLock<mpsc::Sender<(usize, (i32, i32))>> = OnceLock::new();

    unsafe extern "system" fn mouse_hook(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
        let epoch = OPEN_EPOCH.load(Ordering::Acquire);
        if epoch % 2 == 1 && code >= 0 && (message == WM_LBUTTONDOWN as usize || message == WM_RBUTTONDOWN as usize) {
            let point = (*(data as *const MSLLHOOKSTRUCT)).pt;
            if let Some(sender) = CLICKS.get() { let _ = sender.send((epoch, (point.x, point.y))); }
        }
        CallNextHookEx(std::ptr::null_mut(), code, message, data)
    }

    fn outside(point: (i32, i32), origin: (i32, i32), size: (u32, u32)) -> bool {
        let (x, y) = (i64::from(point.0), i64::from(point.1));
        let (left, top) = (i64::from(origin.0), i64::from(origin.1));
        x < left || y < top || x >= left + i64::from(size.0) || y >= top + i64::from(size.1)
    }

    fn should_dismiss(expanded: bool, dragging: bool, point: (i32, i32), origin: (i32, i32), size: (u32, u32)) -> bool {
        expanded && !dragging && outside(point, origin, size)
    }

    // Sample the cursor without enlarging the resting window or collecting mouse moves.
    // Recheck live geometry on the UI thread so queued samples cannot reopen a closed panel.
    fn update_preview(app: &AppHandle) {
        let Ok(window) = task_overlay_window(app) else { return; };
        let state = app.state::<TaskOverlayState>();
        let Ok(mut placement) = state.placement.try_lock() else { return; };
        if placement.expanded || placement.drag_origin.is_some() { return; }
        let (Ok(point), Ok(origin), Ok(size), Ok(scale)) = (app.cursor_position(), window.outer_position(), window.outer_size(), window.scale_factor()) else { return; };
        let dx = (point.x - origin.x as f64 - size.width as f64 / 2.0).abs() / scale;
        let dy = (point.y - origin.y as f64) / scale;
        let near = dx <= 34.0 && (0.0..=20.0).contains(&dy);
        let within_preview = dx <= PREVIEW_WIDTH / 2.0 + 1.0 && (0.0..=PREVIEW_HEIGHT + 1.0).contains(&dy);
        if !within_preview { placement.suppress_preview = false; }
        let next = preview_visible(placement.preview, placement.suppress_preview, near, within_preview);
        if next == placement.preview { return; }
        placement.preview = next;
        drop(placement);
        let _ = place_and_show(app);
    }

    fn preview_visible(current: bool, suppressed: bool, near: bool, within: bool) -> bool {
        !suppressed && (near || (current && within))
    }

    pub fn start(app: AppHandle) -> Result<(), String> {
        let preview_app = app.clone();
        let (click_tx, click_rx) = mpsc::channel();
        CLICKS.set(click_tx).map_err(|_| "Tasks click observer already started".to_string())?;
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || unsafe {
            let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), std::ptr::null_mut(), 0);
            if hook.is_null() { let _ = ready_tx.send(false); return; }
            let _ = ready_tx.send(true);
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            UnhookWindowsHookEx(hook);
        });
        if !ready_rx.recv().map_err(|error| error.to_string())? { return Err("Could not start Tasks click observer".into()); }
        std::thread::spawn(move || {
            while let Ok((epoch, point)) = click_rx.recv() {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || {
                    if epoch != OPEN_EPOCH.load(Ordering::Acquire) { return; }
                    let Some(window) = handle.get_webview_window(TASK_OVERLAY) else { return; };
                    let state = handle.state::<TaskOverlayState>();
                    let Ok(placement) = state.placement.lock() else { return; };
                    if !placement.expanded || placement.drag_origin.is_some() { return; }
                    let (Ok(origin), Ok(size)) = (window.outer_position(), window.outer_size()) else { return; };
                    let dismiss = should_dismiss(placement.expanded, placement.drag_origin.is_some(), point, (origin.x, origin.y), (size.width, size.height));
                    drop(placement);
                    if dismiss { let _ = show_collapsed(&handle); }
                });
            }
        });
        let probe = preview_app;
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(65));
            if OPEN_EPOCH.load(Ordering::Acquire) % 2 == 1 { continue; }
            let handle = probe.clone();
            let (done, completed) = mpsc::sync_channel(1);
            if probe.run_on_main_thread(move || {
                update_preview(&handle);
                let _ = done.send(());
            }).is_err() || completed.recv().is_err() { break; }
        });
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::{outside, should_dismiss};
        #[test]
        fn rapid_reopen_invalidates_clicks_from_the_previous_panel() {
            let first = super::next_epoch(0, true).unwrap();
            assert_eq!(super::next_epoch(first, true), None);
            let closed = super::next_epoch(first, false).unwrap();
            let reopened = super::next_epoch(closed, true).unwrap();
            assert_ne!(first, reopened);
        }

        #[test]
        fn delayed_proximity_after_close_cannot_reveal_the_label() {
            assert!(!super::preview_visible(false, true, true, true));
            assert!(super::preview_visible(false, false, true, true));
            assert!(super::preview_visible(true, false, false, true));
            assert!(!super::preview_visible(true, false, false, false));
        }

        #[test]
        fn ignores_inside_collapsed_and_dragging() {
            let rect = ((0, 0), (210, 320));
            assert!(!should_dismiss(true, false, (20, 20), rect.0, rect.1));
            assert!(!should_dismiss(false, false, (300, 20), rect.0, rect.1));
            assert!(!should_dismiss(true, true, (300, 20), rect.0, rect.1));
            assert!(should_dismiss(true, false, (300, 20), rect.0, rect.1));
        }
        #[test]
        fn physical_bounds_include_inside_and_exclude_right_bottom() {
            assert!(!outside((-1900, 10), (-1920, 0), (315, 480)));
            assert!(!outside((-1606, 479), (-1920, 0), (315, 480)));
            assert!(outside((-1605, 10), (-1920, 0), (315, 480)));
            assert!(outside((-1910, 480), (-1920, 0), (315, 480)));
            assert!(outside((-1921, 0), (-1920, 0), (315, 480)));
        }
    }
}
