//! Owned Windows process tree on a private desktop. Never attaches to or kills
//! an existing FL Studio. Assign the job atomically at process creation.
//! Compatibility mode stays on the user's desktop and hides only the windows of
//! processes inside this attempt's job.
use std::{
    collections::HashMap,
    ffi::OsStr,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::null,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use windows_sys::core::BOOL;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::{
            CreateJobObjectW, JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList,
            JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
            TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        StationsAndDesktops::{
            CloseDesktop, CreateDesktopW, DESKTOP_CREATEWINDOW, DESKTOP_READOBJECTS,
            DESKTOP_WRITEOBJECTS, HDESK,
        },
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
            InitializeProcThreadAttributeList, UpdateProcThreadAttribute, WaitForSingleObject,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
            PROC_THREAD_ATTRIBUTE_JOB_LIST, STARTUPINFOEXW,
        },
    },
    UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindow, GetWindowLongW, GetWindowThreadProcessId, IsWindow,
        IsWindowVisible, PostMessageW, ShowWindowAsync, GWL_STYLE, GW_OWNER, SW_HIDE, SW_SHOWNA,
        WM_CLOSE, WS_DISABLED,
    },
};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
struct Desktop(HDESK);
impl Drop for Desktop {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseDesktop(self.0);
            }
        }
    }
}
struct Attributes(Vec<usize>);
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.0.as_mut_ptr() as _);
        }
    }
}

fn wide(s: &OsStr) -> Result<Vec<u16>, String> {
    let mut chars: Vec<_> = s.encode_wide().collect();
    if chars.contains(&0) {
        return Err("A process argument contains a NUL character".into());
    }
    chars.push(0);
    Ok(chars)
}

// Microsoft CRT quoting, not shell quoting. No cmd.exe / PowerShell involved.
pub(super) fn quote(value: &str) -> String {
    let mut result = String::from("\"");
    let mut slashes = 0;
    for ch in value.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                result.push_str(&"\\".repeat(slashes * 2 + 1));
                result.push('"');
                slashes = 0;
            }
            _ => {
                result.push_str(&"\\".repeat(slashes));
                slashes = 0;
                result.push(ch);
            }
        }
    }
    result.push_str(&"\\".repeat(slashes * 2));
    result.push('"');
    result
}

fn error(stage: &str) -> String {
    format!("{stage}: {}", std::io::Error::last_os_error())
}

#[cfg(test)]
pub(super) fn run(
    executable: &Path,
    args: &[String],
    directory: &Path,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<u32, String> {
    run_with_mode(executable, args, directory, cancel, timeout, false)
}

pub(super) fn run_with_mode(
    executable: &Path,
    args: &[String],
    directory: &Path,
    cancel: &AtomicBool,
    timeout: Duration,
    compatibility: bool,
) -> Result<u32, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled before starting".into());
    }
    if timeout.is_zero() {
        return Err("Timeout must be greater than zero".into());
    }
    let application = wide(executable.as_os_str())?;
    let command = std::iter::once(
        executable
            .to_str()
            .ok_or("Executable path must be Unicode")?
            .to_owned(),
    )
    .chain(args.iter().cloned())
    .map(|v| quote(&v))
    .collect::<Vec<_>>()
    .join(" ");
    let mut command = wide(OsStr::new(&command))?;
    if command.len() > 32767 {
        return Err("Export command line is too long".into());
    }
    let cwd = wide(directory.as_os_str())?;
    let mut desktop_name = wide(OsStr::new(&format!("1ce-render-{}", super::attempt_id())))?;
    unsafe {
        let diagnostic_current_desktop = compatibility;
        let desktop = if diagnostic_current_desktop {
            Desktop(std::ptr::null_mut())
        } else {
            Desktop(CreateDesktopW(
                desktop_name.as_ptr(),
                null(),
                null(),
                0,
                DESKTOP_CREATEWINDOW | DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS,
                null(),
            ))
        };
        if !diagnostic_current_desktop && desktop.0.is_null() {
            return Err(error("Create private desktop"));
        }
        let job = Handle(CreateJobObjectW(null(), null()));
        if job.0.is_null() {
            return Err(error("Create render job"));
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            &limits as *const _ as _,
            std::mem::size_of_val(&limits) as u32,
        ) == 0
        {
            return Err(error("Set render job limits"));
        }
        // Windows 10+ can attach the owned job before any child code runs,
        // without starting and manually resuming a suspended primary thread.
        // Keep both the attribute storage and job-handle array alive until deletion.
        let jobs = [job.0];
        let mut bytes = 0;
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut bytes);
        if bytes == 0 || bytes > 1024 * 1024 {
            return Err(error("Size process attributes"));
        }
        let mut storage = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
        if InitializeProcThreadAttributeList(storage.as_mut_ptr() as _, 1, 0, &mut bytes) == 0 {
            return Err(error("Initialize process attributes"));
        }
        let mut attributes = Attributes(storage);
        let mut startup: STARTUPINFOEXW = std::mem::zeroed();
        startup.StartupInfo.cb = std::mem::size_of_val(&startup) as u32;
        startup.lpAttributeList = attributes.0.as_mut_ptr() as _;
        if UpdateProcThreadAttribute(
            startup.lpAttributeList,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            jobs.as_ptr() as _,
            std::mem::size_of_val(&jobs),
            std::ptr::null_mut(),
            null(),
        ) == 0
        {
            return Err(error("Attach owned job at creation"));
        }
        startup.StartupInfo.lpDesktop = if diagnostic_current_desktop {
            std::ptr::null_mut()
        } else {
            desktop_name.as_mut_ptr()
        };
        if diagnostic_current_desktop {
            // STARTF_USESHOWWINDOW + SW_HIDE. FL Studio ignores this start hint,
            // so the wait loop below also hides the job's windows as they appear.
            startup.StartupInfo.dwFlags = 1;
            startup.StartupInfo.wShowWindow = SW_HIDE as u16;
        }
        let mut info: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(
            application.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            null(),
            cwd.as_ptr(),
            &startup.StartupInfo,
            &mut info,
        ) == 0
        {
            return Err(error("Launch renderer in owned job"));
        }
        drop(attributes);
        let process = Handle(info.hProcess);
        let thread = Handle(info.hThread);
        let started = Instant::now();
        let mut hider = diagnostic_current_desktop.then(|| JobWindowHider::new(job.0));
        // A short poll keeps a compatibility-mode window from staying on screen.
        let poll_ms = if hider.is_some() { 15 } else { 100 };
        let result = loop {
            if cancel.load(Ordering::Acquire) {
                break Err("Export cancelled; partial output retained for inspection".into());
            }
            if started.elapsed() >= timeout {
                break Err(
                    "Export timed out. A plugin may need attention; partial output retained".into(),
                );
            }
            if let Some(hider) = hider.as_mut() {
                hider.hide_visible();
            }
            match WaitForSingleObject(process.0, poll_ms) {
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    if GetExitCodeProcess(process.0, &mut code) == 0 {
                        break Err(error("Read renderer exit code"));
                    }
                    break Ok(code);
                }
                WAIT_TIMEOUT => {}
                _ => break Err(error("Wait for renderer")),
            }
        };
        // Even on success, no bridge/plugin child from this attempt is left behind.
        if TerminateJobObject(job.0, 1) == 0 {
            return Err(error(
                "Stop owned renderer job; preferences recovery retained",
            ));
        }
        // TerminateJobObject is asynchronous. Waiting for the root alone is not
        // enough: an FL child can still be alive when preferences are restored.
        let stopped = wait_for_owned_job(job.0, process.0);
        drop(thread);
        drop(process);
        drop(job);
        drop(desktop);
        stopped?;
        result
    }
}

/// FL Studio windows that stay hidden for the whole render, even while modal.
const BACKGROUND_CLASSES: [&str; 4] = [
    "TApplication",
    "TFruityLoopsMainForm",
    "TLightweightLayeredControl",
    "TWAVRenderForm",
];
/// FL Studio's "Problems loading the project" notice. In testing it closed by
/// itself only while on screen: hidden or moved off screen, the render waited
/// until the timeout. Close it at once instead, as a user would.
const CLOSE_CLASSES: [&str; 1] = ["TMissingPluginsForm"];
/// A hidden dialog that still blocks its owner after this long may need the
/// user (for example a plugin prompt): show it again instead of waiting for
/// the export timeout.
const REVEAL_AFTER: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(20)
};
/// An async request is applied when the owner thread next pumps messages.
const REQUEST_AGAIN_AFTER: Duration = Duration::from_millis(250);

struct TrackedWindow {
    first_seen: Instant,
    last_request: Option<Instant>,
    revealed: bool,
}

/// Hides top-level windows that belong to processes in one owned render job.
/// A user's own FL Studio is never in that job, so its windows are never touched.
struct JobWindowHider {
    job: HANDLE,
    windows: HashMap<usize, TrackedWindow>,
}

impl JobWindowHider {
    fn new(job: HANDLE) -> Self {
        Self {
            job,
            windows: HashMap::new(),
        }
    }

    fn hide_visible(&mut self) {
        let ids = job_process_ids(self.job);
        if ids.is_empty() {
            return;
        }
        let now = Instant::now();
        for window in visible_top_level_windows(&ids) {
            let tracked = self
                .windows
                .entry(window as usize)
                .or_insert(TrackedWindow {
                    first_seen: now,
                    last_request: None,
                    revealed: false,
                });
            if tracked.revealed
                || tracked
                    .last_request
                    .is_some_and(|at| now.duration_since(at) < REQUEST_AGAIN_AFTER)
            {
                continue;
            }
            tracked.last_request = Some(now);
            // Async on purpose: a busy FL UI thread must never stall the
            // cancel and timeout checks of the wait loop.
            unsafe {
                if CLOSE_CLASSES.contains(&class_name(window).as_str()) {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                }
                ShowWindowAsync(window, SW_HIDE);
            }
        }
        self.reveal_blocking_dialogs(&ids, now);
    }

    fn reveal_blocking_dialogs(&mut self, ids: &[u32], now: Instant) {
        self.windows
            .retain(|&window, _| unsafe { IsWindow(window as HWND) } != 0);
        for (&key, tracked) in self.windows.iter_mut() {
            if tracked.revealed || now.duration_since(tracked.first_seen) < REVEAL_AFTER {
                continue;
            }
            let window = key as HWND;
            let mut owner_process = 0;
            unsafe { GetWindowThreadProcessId(window, &mut owner_process) };
            // A recycled handle from another process is never shown.
            if !ids.contains(&owner_process) || unsafe { IsWindowVisible(window) } != 0 {
                continue;
            }
            let class = class_name(window);
            if BACKGROUND_CLASSES.contains(&class.as_str()) || !blocks_owner(window, &class) {
                continue;
            }
            unsafe { ShowWindowAsync(window, SW_SHOWNA) };
            tracked.revealed = true;
        }
    }
}

/// A modal dialog disables its owner. A standard Windows dialog (#32770), such
/// as a plugin's message box, can also block without an owner.
fn blocks_owner(window: HWND, class: &str) -> bool {
    if class == "#32770" {
        return true;
    }
    let owner = unsafe { GetWindow(window, GW_OWNER) };
    !owner.is_null() && unsafe { GetWindowLongW(owner, GWL_STYLE) } as u32 & WS_DISABLED != 0
}

fn class_name(window: HWND) -> String {
    let mut name = [0u16; 256];
    let len = unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) };
    String::from_utf16_lossy(&name[..len.max(0) as usize])
}

fn job_process_ids(job: HANDLE) -> Vec<u32> {
    // Same layout as JOBOBJECT_BASIC_PROCESS_ID_LIST, with room for 128 ids.
    #[repr(C)]
    struct ProcessIds {
        assigned: u32,
        listed: u32,
        ids: [usize; 128],
    }
    let mut list: ProcessIds = unsafe { std::mem::zeroed() };
    // On ERROR_MORE_DATA the first entries are still filled; use those. Any
    // other failure leaves `listed` at zero, so nothing is hidden.
    unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicProcessIdList,
            &mut list as *mut _ as _,
            std::mem::size_of_val(&list) as u32,
            std::ptr::null_mut(),
        );
    }
    let listed = (list.listed as usize).min(list.ids.len());
    list.ids[..listed].iter().map(|&id| id as u32).collect()
}

fn visible_top_level_windows(process_ids: &[u32]) -> Vec<HWND> {
    struct Search<'a> {
        process_ids: &'a [u32],
        found: Vec<HWND>,
    }
    unsafe extern "system" fn visit(window: HWND, context: LPARAM) -> BOOL {
        unsafe {
            let search = &mut *(context as *mut Search);
            let mut owner = 0;
            GetWindowThreadProcessId(window, &mut owner);
            if owner != 0 && search.process_ids.contains(&owner) && IsWindowVisible(window) != 0 {
                search.found.push(window);
            }
        }
        1
    }
    let mut search = Search {
        process_ids,
        found: Vec::new(),
    };
    unsafe {
        EnumWindows(Some(visit), &mut search as *mut Search as LPARAM);
    }
    search.found
}

fn wait_for_owned_job(job: HANDLE, root: HANDLE) -> Result<(), String> {
    const LIMIT: Duration = Duration::from_secs(5);
    let started = Instant::now();
    loop {
        let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicAccountingInformation,
                &mut accounting as *mut _ as _,
                std::mem::size_of_val(&accounting) as u32,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(error("Confirm owned renderer shutdown"));
        }
        // The job count can reach zero a moment before the killed root process
        // is signaled, and the "other FL Studio open" check before restoring
        // preferences reads that signal. Wait for both.
        let left = LIMIT.saturating_sub(started.elapsed());
        if accounting.ActiveProcesses == 0
            && unsafe { WaitForSingleObject(root, left.as_millis().max(1) as u32) } == WAIT_OBJECT_0
        {
            return Ok(());
        }
        if started.elapsed() >= LIMIT {
            return Err(
                "Owned renderer shutdown is still pending; render preferences recovery retained"
                    .into(),
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn powershell() -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32/WindowsPowerShell/v1.0/powershell.exe")
    }
    fn args(script: &str) -> Vec<String> {
        ["-NoProfile", "-NonInteractive", "-Command", script]
            .map(String::from)
            .to_vec()
    }
    #[test]
    fn quoting_handles_spaces_quotes_and_trailing_slashes() {
        assert_eq!(quote("a b"), "\"a b\"");
        assert_eq!(quote("x\\"), "\"x\\\\\"");
        assert_eq!(quote("a\"b"), "\"a\\\"b\"");
    }
    #[test]
    fn owned_process_exits_and_nonzero_code_is_preserved() {
        assert_eq!(
            run(
                &powershell(),
                &args("exit 7"),
                &std::env::temp_dir(),
                &AtomicBool::new(false),
                Duration::from_secs(20)
            )
            .unwrap(),
            7
        );
    }
    #[test]
    fn timeout_and_cancellation_do_not_kill_unrelated_process() {
        use std::os::windows::process::CommandExt;
        let unrelated = std::process::Command::new(powershell())
            .args(args("Start-Sleep 20"))
            .creation_flags(0x08000000)
            .spawn()
            .unwrap();
        let mut unrelated = unrelated;
        let result = run(
            &powershell(),
            &args("Start-Sleep 20"),
            &std::env::temp_dir(),
            &AtomicBool::new(false),
            Duration::from_millis(200),
        );
        let alive = unrelated.try_wait().unwrap().is_none();
        let _ = unrelated.kill();
        let _ = unrelated.wait();
        assert!(result.unwrap_err().contains("timed out"));
        assert!(alive);
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                cancel.store(true, Ordering::Release);
            });
            assert!(run(
                &powershell(),
                &args("Start-Sleep 20"),
                &std::env::temp_dir(),
                &cancel,
                Duration::from_secs(20)
            )
            .unwrap_err()
            .contains("cancelled"));
        });
    }
    #[test]
    fn compatibility_mode_hides_only_windows_in_the_render_job() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
        };
        // A visible window outside the job (this test process) must stay visible.
        // Off-screen and without a taskbar button, so the test does not flash.
        let class = wide(OsStr::new("STATIC")).unwrap();
        let unrelated = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                null(),
                WS_POPUP | WS_VISIBLE,
                -4000,
                -4000,
                40,
                40,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                null(),
            )
        };
        assert!(!unrelated.is_null());
        // The owned child exits 0 only after its window was visible, got
        // hidden, and stayed hidden past the reveal delay (it blocks nothing).
        // Exit 3: the window could not be shown. Exit 4: it was never hidden.
        // Exit 5: it was shown again.
        let result = run_compatibility_script(
            r#"[void]$u::ShowWindow($main.Handle, 5)
if (-not $u::IsWindowVisible($main.Handle)) { exit 3 }
$deadline = [DateTime]::UtcNow.AddSeconds(20)
$hiddenAt = $null
while ([DateTime]::UtcNow -lt $deadline) {
  [System.Windows.Forms.Application]::DoEvents()
  $visible = $u::IsWindowVisible($main.Handle)
  if ($hiddenAt -eq $null) { if (-not $visible) { $hiddenAt = [DateTime]::UtcNow } }
  elseif ($visible) { exit 5 }
  elseif (([DateTime]::UtcNow - $hiddenAt).TotalSeconds -gt 3.5) { exit 0 }
  Start-Sleep -Milliseconds 20
}
exit 4
"#,
        );
        let unrelated_visible = unsafe { IsWindowVisible(unrelated) } != 0;
        unsafe {
            DestroyWindow(unrelated);
        }
        assert_eq!(result.unwrap(), 0, "Owned window was not hidden");
        assert!(
            unrelated_visible,
            "A window outside the render job was hidden"
        );
    }
    #[test]
    fn compatibility_mode_shows_a_blocking_dialog_again_but_not_its_owner() {
        // The owned child opens a modal dialog over its main window. Exit 0:
        // the dialog was hidden, then shown again after the reveal delay,
        // while the main window stayed hidden. Exit 4: the dialog was never
        // shown again. Exit 6: the main window was shown again too.
        let result = run_compatibility_script(
            r#"[void]$u::ShowWindow($main.Handle, 5)
# A WinForms modal dialog ends when hidden from outside; FL Studio's Delphi
# dialogs stay modal. Ignore the hide notice to behave like FL Studio.
Add-Type -ReferencedAssemblies System.Windows.Forms -TypeDefinition 'public class OneceStubbornDialog : System.Windows.Forms.Form { protected override void WndProc(ref System.Windows.Forms.Message m) { if (m.Msg == 0x18 && m.WParam == System.IntPtr.Zero) { DefWndProc(ref m); return; } base.WndProc(ref m); } }'
$dialog = New-Object OneceStubbornDialog
$dialog.FormBorderStyle = 'None'
$dialog.ShowInTaskbar = $false
$dialog.StartPosition = 'Manual'
$dialog.Location = New-Object System.Drawing.Point(-4000, -4000)
$dialog.Size = New-Object System.Drawing.Size(40, 40)
$script:code = 4
$script:hidden = $false
$started = [DateTime]::UtcNow
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 20
$timer.add_Tick({
  $visible = $u::IsWindowVisible($dialog.Handle)
  if (-not $script:hidden) { if (-not $visible) { $script:hidden = $true } }
  elseif ($visible) {
    $script:code = if ($u::IsWindowVisible($main.Handle)) { 6 } else { 0 }
    $timer.Stop(); $dialog.Close()
  }
  if (([DateTime]::UtcNow - $started).TotalSeconds -gt 20) { $timer.Stop(); $dialog.Close() }
})
$dialog.add_Shown({ $timer.Start() })
[void]$dialog.ShowDialog($main)
exit $script:code
"#,
        );
        assert_eq!(result.unwrap(), 0, "Blocking dialog handling failed");
    }
    /// Runs a fixed PowerShell test script in an owned job in compatibility
    /// mode. The script gets `$u` (IsWindowVisible, ShowWindow), a
    /// `New-OffscreenForm` helper and `$main`, an off-screen form already
    /// shown once. The first show takes the hidden start hint, like a
    /// well-behaved app; FL Studio ignores it, so scripts show `$main` again.
    fn run_compatibility_script(body: &str) -> Result<u32, String> {
        let root =
            std::env::temp_dir().join(format!("onece-window-hide-{}", super::super::attempt_id()));
        std::fs::create_dir(&root).unwrap();
        let script = root.join("window.ps1");
        std::fs::write(
            &script,
            format!(
                r#"Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$u = Add-Type -Name Visibility -Namespace OneceHideTest -MemberDefinition '[DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr h); [DllImport("user32.dll")] public static extern bool ShowWindow(System.IntPtr h, int c);' -PassThru
function New-OffscreenForm {{
  $f = New-Object System.Windows.Forms.Form
  $f.FormBorderStyle = 'None'
  $f.ShowInTaskbar = $false
  $f.StartPosition = 'Manual'
  $f.Location = New-Object System.Drawing.Point(-4000, -4000)
  $f.Size = New-Object System.Drawing.Size(40, 40)
  $f
}}
$main = New-OffscreenForm
$main.Show()
{body}"#
            ),
        )
        .unwrap();
        let result = run_with_mode(
            &powershell(),
            &[
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                script.to_string_lossy().into_owned(),
            ],
            &root,
            &AtomicBool::new(false),
            Duration::from_secs(40),
            true,
        );
        let started = Instant::now();
        while std::fs::remove_dir_all(&root).is_err() && started.elapsed() < Duration::from_secs(3)
        {
            std::thread::sleep(Duration::from_millis(25));
        }
        result
    }
    #[test]
    fn child_process_is_stopped_with_its_render_job() {
        assert_owned_child_stopped(false);
    }
    #[test]
    fn successful_root_exit_waits_for_owned_children_before_settings_restoration() {
        assert_owned_child_stopped(true);
    }
    fn assert_owned_child_stopped(normal_exit: bool) {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let root =
            std::env::temp_dir().join(format!("onece-process-tree-{}", super::super::attempt_id()));
        std::fs::create_dir(&root).unwrap();
        // Fixed test script; paths are passed as arguments to the native runner.
        let script = root.join("child.ps1");
        let mut script_text = "$p = Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList '-NoProfile -NonInteractive -Command Start-Sleep 30' -WindowStyle Hidden -PassThru\n$p.Id | Set-Content -LiteralPath (Join-Path $PSScriptRoot 'child.pid')\n".to_owned();
        if !normal_exit {
            script_text.push_str("Start-Sleep 30\n");
        }
        std::fs::write(&script, script_text).unwrap();
        let result = run(
            &powershell(),
            &[
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-File".into(),
                script.to_string_lossy().into_owned(),
            ],
            &root,
            &AtomicBool::new(false),
            // Room for two PowerShell starts while other tests load a slow
            // CI runner; the script itself sleeps for 30 s.
            Duration::from_secs(if normal_exit { 20 } else { 10 }),
        );
        if normal_exit {
            assert_eq!(result.unwrap(), 0);
        } else {
            assert!(result.unwrap_err().contains("timed out"));
        }
        let pid: u32 = std::fs::read_to_string(root.join("child.pid"))
            .expect("Child must actually start during the test")
            .trim()
            .parse()
            .unwrap();
        unsafe {
            let child = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid));
            if !child.0.is_null() {
                let mut code = 259;
                assert_ne!(GetExitCodeProcess(child.0, &mut code), 0);
                // The runner must await every owned child, not just its root.
                assert_ne!(
                    code, 259,
                    "Owned child remained running after job cancellation"
                );
            }
        }
        // The OS/antivirus can briefly retain the terminated process's cwd.
        let started = Instant::now();
        loop {
            match std::fs::remove_dir_all(&root) {
                Ok(()) => break,
                Err(e)
                    if matches!(e.raw_os_error(), Some(5 | 32))
                        && started.elapsed() < Duration::from_secs(3) =>
                {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => panic!("Could not clean private test directory: {e}"),
            }
        }
    }
}
