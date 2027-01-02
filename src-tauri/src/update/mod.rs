//! Tells the user about a newer version and, with a click, installs it (docs/updates.md). It reads
//! the public list of releases by itself, but never downloads or installs without the click.
//! The requests carry no account, e-mail, installed version or identifier of this PC.
mod close;
mod flow;
mod package;

use crate::{desktop_upload::shell_open, job_store::now, work::Kind};
use flow::{Package, Trouble};
use reqwest::{header::ACCEPT, Client, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::Notify;

struct Source<'a> {
    /// The list of releases, in the format of the GitHub API.
    releases: &'a str,
    /// Only files below this address are opened or installed.
    downloads: &'a str,
}
/// Where new versions are published. This is the only place in the app with the address.
const SOURCE: Source = Source {
    releases: "https://api.github.com/repos/1cedotlol/1ce-desktop/releases?per_page=10",
    downloads: "https://github.com/1cedotlol/1ce-desktop/releases/download/",
};
const INSTALLER: &str = "_x64-setup.exe";
/// Describes the installer to the updater, with its signature.
const MANIFEST: &str = "latest.json";

const AFTER_OPENING: Duration = Duration::from_secs(10);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const AFTER_FAILURE: Duration = Duration::from_secs(30 * 60);
/// Opening the window again does not check before this. GitHub answers 60 requests per hour.
const BETWEEN: Duration = Duration::from_secs(15 * 60);
const LIMIT: Duration = Duration::from_secs(10);
const MAX_ANSWER: usize = 2 * 1024 * 1024;
const MAX_CHANGES: usize = 6;
const MAX_CHANGE: usize = 160;

#[derive(Deserialize)]
struct Published {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    published_at: Option<String>,
    body: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Newer {
    version: Version,
    changes: Vec<String>,
    published: Option<String>,
    installer: Url,
    /// Without it, this version is only installed by hand.
    manifest: Option<Url>,
}

/// A reason, with the sentence for the user.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Say {
    code: &'static str,
    message: String,
}
impl<T: Into<String>> From<(&'static str, T)> for Say {
    fn from((code, message): (&'static str, T)) -> Self {
        let message = message.into();
        Say { code, message }
    }
}

/// How far the update is.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Progress {
    phase: &'static str,
    done: u64,
    total: Option<u64>,
    blocks: Vec<Say>,
    error: Option<Say>,
}
impl Progress {
    fn at(phase: &'static str) -> Self {
        Progress {
            phase,
            done: 0,
            total: None,
            blocks: Vec::new(),
            error: None,
        }
    }
    fn blocked(kinds: &[Kind]) -> Self {
        Progress {
            blocks: kinds.iter().map(|kind| kind.says().into()).collect(),
            ..Progress::at("blocked")
        }
    }
    fn failed(trouble: Trouble) -> Self {
        Progress {
            error: Some(trouble.says().into()),
            ..Progress::at("failed")
        }
    }
    /// Nothing is going on: the user may click again.
    fn over(&self) -> bool {
        matches!(self.phase, "blocked" | "failed")
    }
}

/// How the last update ended, told after the app opens again.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Outcome {
    state: &'static str,
    version: String,
    message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    state: &'static str,
    current: String,
    latest: Option<String>,
    changes: Vec<String>,
    published: Option<String>,
    checked_at: Option<u64>,
    can_install: bool,
    update: Option<Progress>,
    result: Option<Outcome>,
}

#[derive(Default)]
struct Known {
    checking: bool,
    failed: bool,
    newer: Option<Newer>,
    checked_at: Option<u64>,
    checks: u64,
    update: Option<Progress>,
    result: Option<Outcome>,
    /// Each click gets its own number. What an older one still says does not count.
    turn: u64,
    /// Ends the download of this turn.
    stop: Arc<Notify>,
    /// Verified, but something was running. The next click does not download it again.
    kept: Option<(Version, Arc<dyn Package>)>,
}
/// One click on Update.
struct Click {
    turn: u64,
    newer: Newer,
    stop: Arc<Notify>,
}
#[derive(Default)]
pub(crate) struct Updates {
    known: Mutex<Known>,
    one: tokio::sync::Mutex<()>,
    /// The main window was closed and is open again.
    opened: Notify,
}

fn installed() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the package version is valid")
}

impl Known {
    fn status(&self) -> Status {
        let newer = self.newer.as_ref().filter(|_| !self.checking);
        Status {
            state: match () {
                _ if self.checking => "checking",
                _ if newer.is_some() => "available",
                _ if self.failed => "unavailable",
                _ => "current",
            },
            current: installed().to_string(),
            latest: newer.map(|newer| newer.version.to_string()),
            changes: newer.map_or(Vec::new(), |newer| newer.changes.clone()),
            published: newer.and_then(|newer| newer.published.clone()),
            checked_at: self.checked_at,
            can_install: newer.is_some_and(|newer| newer.manifest.is_some()),
            update: self.update.clone(),
            result: self.result.clone(),
        }
    }
}

impl Updates {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(|error| error.into_inner())
    }
    fn status(&self) -> Status {
        self.known().status()
    }
    /// Tells the screen what changed, if anything. Still under the lock, so the screen hears of
    /// the changes in the order in which they happened.
    fn change<T>(&self, tell: impl Fn(&Status), edit: impl FnOnce(&mut Known) -> T) -> T {
        let mut known = self.known();
        let before = known.status();
        let done = edit(&mut known);
        let after = known.status();
        if after != before {
            tell(&after);
        }
        done
    }

    /// The click on Update. `None` when there is nothing to install or an update is going on.
    fn click(&self, tell: impl Fn(&Status)) -> Option<Click> {
        self.change(tell, |known| {
            let newer = known.newer.clone().filter(|newer| newer.manifest.is_some())?;
            if known.update.as_ref().is_some_and(|update| !update.over()) {
                return None;
            }
            known.turn += 1;
            known.stop = Arc::default();
            known.result = None;
            known.update = Some(Progress::at("downloading"));
            Some(Click {
                turn: known.turn,
                newer,
                stop: known.stop.clone(),
            })
        })
    }
    /// False when this turn is over: the user cancelled, or clicked again.
    fn show(&self, turn: u64, progress: Progress, tell: impl Fn(&Status)) -> bool {
        self.change(tell, |known| {
            let mine = known.turn == turn;
            if mine {
                if progress.phase == "failed" {
                    known.kept = None;
                }
                known.update = Some(progress);
            }
            mine
        })
    }
    fn end(&self, turn: u64, tell: impl Fn(&Status)) {
        self.change(tell, |known| {
            if known.turn == turn {
                known.update = None;
            }
        });
    }
    /// Too late once it is installing.
    fn cancel(&self, tell: impl Fn(&Status)) {
        self.change(tell, |known| {
            if known.update.as_ref().is_some_and(|update| update.phase != "installing") {
                known.turn += 1;
                known.stop.notify_one();
                known.update = None;
                known.kept = None;
            }
        });
    }
    /// The periodic check must not stop forever because of a failure that nobody closed.
    fn dismiss(&self, tell: impl Fn(&Status)) {
        self.change(tell, |known| {
            if known.update.as_ref().is_some_and(|update| update.phase == "failed") {
                known.update = None;
            }
        });
    }
    /// False when this turn is over.
    fn keep(&self, click: &Click, package: &Arc<dyn Package>) -> bool {
        let mut known = self.known();
        let mine = known.turn == click.turn;
        if mine {
            known.kept = Some((click.newer.version.clone(), package.clone()));
        }
        mine
    }
    fn take_kept(&self, version: &Version) -> Option<Arc<dyn Package>> {
        let (kept, package) = self.known().kept.take()?;
        (kept == *version).then_some(package)
    }

    /// One check at a time: who asks during a check gets the answer of that check. During an
    /// update there is nothing to check.
    async fn check(&self, source: &Source<'_>, current: &Version, tell: impl Fn(&Status)) -> Status {
        let before = self.known().checks;
        let _one = self.one.lock().await;
        let begun = self.change(&tell, |known| {
            known.checking = known.checks == before && known.update.is_none();
            known.checking
        });
        if !begun {
            return self.status();
        }
        let list = tokio::time::timeout(LIMIT, fetch(source.releases)).await;
        self.change(tell, |known| {
            known.checking = false;
            known.checks += 1;
            known.checked_at = Some(now());
            // without an answer, a newer version that was already found stays
            match list.ok().flatten() {
                Some(list) => {
                    known.failed = false;
                    // an update that began meanwhile is about the version found before
                    if known.update.is_none() {
                        known.newer = newest(list, current, source.downloads);
                    }
                }
                None => known.failed = true,
            }
            known.status()
        })
    }

    /// The checks that nobody asks for.
    async fn watch(&self, source: &Source<'_>, current: &Version, tell: impl Fn(&Status) + Copy) {
        loop {
            self.dismiss(tell);
            self.check(source, current, tell).await;
            self.wait().await;
        }
    }
    /// Until the time of the next check, or until the window opens again after a while.
    async fn wait(&self) {
        let failed = self.known().failed;
        let time = tokio::time::sleep(if failed { AFTER_FAILURE } else { EVERY });
        tokio::pin!(time);
        loop {
            tokio::select! {
                _ = &mut time => return,
                _ = self.opened.notified() => if self.old() { return },
            }
        }
    }
    /// Goes by the clock of the PC: the wait above may stand still while the PC sleeps. An update
    /// that is going on, or that has something to say, is left alone.
    fn old(&self) -> bool {
        let known = self.known();
        // a last check in the future means that the clock was set back
        let ago = known.checked_at.and_then(|at| now().checked_sub(at));
        known.update.is_none() && ago.is_none_or(|ago| ago >= BETWEEN.as_secs())
    }
}

async fn fetch(address: &str) -> Option<Vec<Published>> {
    let client = Client::builder().user_agent("1CE-Desktop").build().ok()?;
    let request = client.get(address).header(ACCEPT, "application/vnd.github+json");
    let mut answer = request.send().await.ok()?.error_for_status().ok()?;
    let mut body = Vec::new();
    while let Some(piece) = answer.chunk().await.ok()? {
        if body.len() + piece.len() > MAX_ANSWER {
            return None;
        }
        body.extend_from_slice(&piece);
    }
    serde_json::from_slice(&body).ok()
}

/// The newest release above `current` that has an installer. Who has a final version is not
/// offered an alpha.
fn newest(list: Vec<Published>, current: &Version, downloads: &str) -> Option<Newer> {
    list.into_iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let tag = release.tag_name.trim();
            let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
            let early = release.prerelease || !version.pre.is_empty();
            if version.cmp_precedence(current).is_le() || (early && current.pre.is_empty()) {
                return None;
            }
            let file = |wanted: fn(&str) -> bool| {
                release.assets.iter().find_map(|asset| {
                    let address = Url::parse(&asset.browser_download_url).ok()?;
                    let ours = address.as_str().starts_with(downloads);
                    (ours && wanted(&asset.name)).then_some(address)
                })
            };
            let installer = file(|name| name.ends_with(INSTALLER))?;
            let manifest = file(|name| name == MANIFEST);
            Some(Newer {
                version,
                changes: changes(release.body.as_deref().unwrap_or_default()),
                published: release
                    .published_at
                    .filter(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok()),
                installer,
                manifest,
            })
        })
        .max_by(|a, b| a.version.cmp_precedence(&b.version))
}

/// The list items of the release text, as plain sentences.
fn changes(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            line.strip_prefix("- ").or_else(|| line.strip_prefix("* "))
        })
        .map(|line| {
            let line = line.replace("**", "").replace('`', "");
            let line: String = line.trim().chars().filter(|c| !c.is_control()).collect();
            match line.chars().count() > MAX_CHANGE {
                true => line.chars().take(MAX_CHANGE - 1).chain(['…']).collect(),
                false => line,
            }
        })
        .filter(|line| !line.is_empty())
        .take(MAX_CHANGES)
        .collect()
}

fn tell(app: &AppHandle) -> impl Fn(&Status) + Copy + '_ {
    move |status| {
        let _ = app.emit("update-status", status);
    }
}
async fn check(app: &AppHandle) -> Status {
    let updates = app.state::<Updates>();
    updates.check(&SOURCE, &installed(), tell(app)).await
}

/// Checks in the background. Opening the app never waits for it.
pub(crate) fn start(app: &AppHandle) {
    let result = close::result(app);
    app.state::<Updates>().known().result = result.clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(AFTER_OPENING).await;
        if let Some(result) = result {
            close::sweep(&app, &result.version);
        }
        let updates = app.state::<Updates>();
        updates.watch(&SOURCE, &installed(), tell(&app)).await;
    });
}

/// The main window was closed and is open again. It only leaves a note for `watch`.
pub(crate) fn opened(app: &AppHandle) {
    app.state::<Updates>().opened.notify_one();
}

#[tauri::command]
pub(crate) fn update_status(updates: State<'_, Updates>) -> Status {
    updates.status()
}

#[tauri::command]
pub(crate) async fn update_check(app: AppHandle) -> Status {
    check(&app).await
}

/// The click on Update. The screen hears of the rest in `update-status`.
#[tauri::command]
pub(crate) async fn update_install(app: AppHandle) -> Status {
    let updates = app.state::<Updates>();
    if let Some(click) = updates.click(tell(&app)) {
        close::forget(&app);
        let handle = app.clone();
        // it waits for the disk, the Studio and the installer: not work for the async runtime
        std::thread::spawn(move || {
            let updates = handle.state::<Updates>();
            let desktop = close::Desktop(handle.clone());
            flow::go(&updates, &click, &desktop, &tell(&handle), flow::AGAIN);
        });
    }
    updates.status()
}

#[tauri::command]
pub(crate) async fn update_cancel(app: AppHandle) -> Status {
    let updates = app.state::<Updates>();
    updates.cancel(tell(&app));
    updates.status()
}

/// The user read how the last update ended.
#[tauri::command]
pub(crate) async fn update_seen(app: AppHandle) -> Status {
    close::forget(&app);
    let updates = app.state::<Updates>();
    updates.change(tell(&app), |known| known.result = None);
    updates.status()
}

/// Opens the installer in the browser. The page cannot choose the address.
#[tauri::command]
pub(crate) async fn update_download(app: AppHandle) -> Result<(), String> {
    let updates = app.state::<Updates>();
    let installer = || updates.known().newer.as_ref().map(|newer| newer.installer.clone());
    if installer().is_none() {
        // the app just opened, or an update failed and nothing was checked since then
        check(&app).await;
    }
    let installer = installer().ok_or_else(|| match updates.known().failed {
        true => "Could not find the new version right now. Try again later.",
        false => "There is no new version to download.",
    })?;
    let opened = shell_open(installer.as_str());
    opened
        .then_some(())
        .ok_or_else(|| "Could not open your browser. Try again.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand_in::{serve, Answer};
    use serde_json::{json, Value};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    const DOWNLOADS: &str = "https://github.com/1cedotlol/1ce-desktop/releases/download/";

    impl Newer {
        pub(super) fn sample(version: &str) -> Self {
            pick(json!([release(version)]), "0.0.1-alpha.1").unwrap()
        }
    }
    fn release(version: &str) -> Value {
        let file = format!("1CE.Desktop_{version}_x64-setup.exe");
        json!({
            "tag_name": format!("v{version}"),
            "draft": false,
            "prerelease": version.contains('-'),
            "published_at": "2027-01-05T14:00:00Z",
            "body": "What changed\r\n\r\n- Your **folders** survive a power cut.\r\n- `Exports` are faster.\r\n",
            "assets": [
                { "name": "latest.json", "browser_download_url": format!("{DOWNLOADS}v{version}/latest.json") },
                { "name": file, "browser_download_url": format!("{DOWNLOADS}v{version}/{file}") }
            ]
        })
    }
    fn pick(list: Value, current: &str) -> Option<Newer> {
        let list = serde_json::from_value(list).unwrap();
        newest(list, &Version::parse(current).unwrap(), DOWNLOADS)
    }
    fn found(list: Value, current: &str) -> Option<String> {
        pick(list, current).map(|newer| newer.version.to_string())
    }

    #[test]
    fn offers_only_a_newer_version() {
        let all = json!([
            release("0.2.0-alpha.9"),
            release("0.2.0-alpha.23"),
            release("0.2.0-alpha.22")
        ]);
        // 23 is above 9, which a text comparison would miss
        assert_eq!(found(all.clone(), "0.2.0-alpha.22").unwrap(), "0.2.0-alpha.23");
        assert_eq!(found(all.clone(), "0.2.0-alpha.23"), None);
        assert_eq!(found(all.clone(), "0.2.0"), None);
        assert_eq!(found(json!([]), "0.2.0-alpha.22"), None);
        // the final version is above its alphas, and who has it is not offered an alpha
        let all = json!([release("0.3.0-alpha.1"), release("0.2.0")]);
        assert_eq!(found(all.clone(), "0.2.0-alpha.22").unwrap(), "0.3.0-alpha.1");
        assert_eq!(found(all, "0.1.0").unwrap(), "0.2.0");
    }

    #[test]
    fn ignores_what_cannot_be_installed() {
        let with = |field: &str, value: Value| {
            let mut one = release("0.2.0-alpha.30");
            one[field] = value;
            json!([one, release("0.2.0-alpha.23")])
        };
        let installer = |address: &str| json!([{ "name": "1CE_x64-setup.exe", "browser_download_url": address }]);
        for list in [
            with("draft", json!(true)),
            with("tag_name", json!("nightly")),
            with("assets", json!([])),
            with("assets", json!([{ "name": "source.zip", "browser_download_url": format!("{DOWNLOADS}v1/source.zip") }])),
            with("assets", installer("https://example.com/1CE_x64-setup.exe")),
            with("assets", installer("https://github.com/1cedotlol/1ce-desktop/releases/download/../../../../other/app/releases/download/v1/1CE_x64-setup.exe")),
            with("assets", installer("https://github.com.example.com/1cedotlol/1ce-desktop/releases/download/v1/1CE_x64-setup.exe")),
            with("assets", installer("file:///C:/Windows/1CE_x64-setup.exe")),
        ] {
            assert_eq!(found(list, "0.2.0-alpha.22").unwrap(), "0.2.0-alpha.23");
        }
    }

    #[test]
    fn says_what_changed_in_plain_sentences() {
        let newer = pick(json!([release("0.2.0-alpha.23")]), "0.2.0-alpha.22").unwrap();
        assert_eq!(
            newer.changes,
            ["Your folders survive a power cut.", "Exports are faster."]
        );
        assert_eq!(newer.published.as_deref(), Some("2027-01-05T14:00:00Z"));
        assert_eq!(
            newer.installer.as_str(),
            "https://github.com/1cedotlol/1ce-desktop/releases/download/v0.2.0-alpha.23/1CE.Desktop_0.2.0-alpha.23_x64-setup.exe"
        );

        assert_eq!(
            newer.manifest.unwrap().as_str(),
            "https://github.com/1cedotlol/1ce-desktop/releases/download/v0.2.0-alpha.23/latest.json"
        );

        let long = format!("- {}\n* second\n-\n- \n{}", "é".repeat(300), "- more\n".repeat(20));
        let list = changes(&long);
        assert_eq!(list.len(), MAX_CHANGES);
        assert_eq!(list[0].chars().count(), MAX_CHANGE);
        assert!(list[0].ends_with("é…"));
        assert_eq!(list[1], "second");
        assert!(changes("No list here.").is_empty());
        let mut bare = release("0.2.0-alpha.23");
        bare["body"] = Value::Null;
        bare["published_at"] = json!("yesterday");
        let bare = pick(json!([bare]), "0.2.0-alpha.22").unwrap();
        assert!(bare.changes.is_empty() && bare.published.is_none());
    }

    fn run<T>(work: impl std::future::Future<Output = T>) -> T {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        runtime.enable_all().build().unwrap().block_on(work)
    }
    fn answer(status: u16, body: impl Into<Vec<u8>>) -> Option<Answer> {
        Some(Answer {
            status,
            head: "content-type: application/json\r\n".into(),
            body: body.into(),
        })
    }

    #[test]
    fn a_failed_check_keeps_what_was_found() {
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let origin = serve(move |request, _| {
            assert_eq!((request.method.as_str(), request.path.as_str()), ("GET", "/releases"));
            assert!(request.access.is_empty() && request.body.is_empty());
            match count.fetch_add(1, Ordering::SeqCst) {
                0 => answer(200, "[]"),
                1 => answer(403, "{\"message\":\"rate limit\"}"),
                2 => answer(200, json!([release("99.0.0-alpha.1")]).to_string()),
                3 => answer(200, "<html>Sign in to the hotel Wi-Fi</html>"),
                4 => None,
                _ => answer(200, "[]"),
            }
        });
        let releases = format!("{origin}/releases");
        let source = Source {
            releases: &releases,
            downloads: DOWNLOADS,
        };
        let updates = Updates::default();
        let current = Version::parse("0.2.0-alpha.22").unwrap();
        let first = updates.status();
        assert_eq!((first.state, first.checked_at), ("current", None));
        let states = Mutex::new(Vec::new());
        let tell = |status: &Status| states.lock().unwrap().push(status.state);
        let check = || run(updates.check(&source, &current, tell));

        let status = check();
        assert!(status.checked_at.is_some() && status.latest.is_none());
        assert_eq!(check().state, "unavailable");
        let status = check();
        assert_eq!(status.latest.as_deref(), Some("99.0.0-alpha.1"));
        assert_eq!(status.changes.len(), 2);
        // a strange answer and no answer do not hide it; a release that was taken back does
        assert_eq!(check(), Status { checked_at: updates.known().checked_at, ..status.clone() });
        assert_eq!(check().state, "available");
        assert_eq!(check().state, "current");
        assert_eq!(
            states.into_inner().unwrap(),
            [
                "checking", "current", "checking", "unavailable", "checking", "available",
                "checking", "available", "checking", "available", "checking", "current"
            ]
        );
        let sent = serde_json::to_value(status).unwrap();
        for field in ["state", "current", "latest", "changes", "published", "checkedAt", "canInstall", "update", "result"] {
            assert!(sent.get(field).is_some(), "{field}");
        }
    }

    #[test]
    fn a_release_without_its_description_is_installed_by_hand() {
        let with = |asset: Value| {
            let mut one = release("0.2.0-alpha.23");
            one["assets"][0] = asset;
            pick(json!([one]), "0.2.0-alpha.22").unwrap()
        };
        let other = "https://example.com/latest.json";
        for asset in [
            json!({ "name": "SHA256SUMS.txt", "browser_download_url": format!("{DOWNLOADS}v1/SHA256SUMS.txt") }),
            json!({ "name": MANIFEST, "browser_download_url": other }),
        ] {
            assert!(with(asset).manifest.is_none());
        }
    }

    #[test]
    fn a_check_does_not_touch_an_update() {
        let asked = Arc::new(AtomicUsize::new(0));
        let updates = Arc::new(Updates::default());
        updates.known().newer = Some(Newer::sample("99.0.0-alpha.1"));
        let (count, clicked) = (asked.clone(), updates.clone());
        let list = json!([release("99.0.0-alpha.2")]).to_string();
        let origin = serve(move |_, _| {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                // the click comes while the list is on its way
                assert!(clicked.click(|_| {}).is_some());
            }
            answer(200, list.clone())
        });
        let source = Source {
            releases: &origin,
            downloads: DOWNLOADS,
        };
        let check = |tell: &dyn Fn(&Status)| run(updates.check(&source, &installed(), tell));
        let latest = |status: Status| status.latest.unwrap();

        assert_eq!(latest(check(&|_| {})), "99.0.0-alpha.1");
        assert_eq!(latest(check(&|_| panic!("nothing changed"))), "99.0.0-alpha.1");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        let turn = updates.known().turn;

        // a failure that nobody closed does not stop the checks forever
        assert!(updates.show(turn, Progress::failed(Trouble::Offline), |_| {}));
        updates.dismiss(|status| assert!(status.update.is_none()));
        assert_eq!(latest(check(&|_| {})), "99.0.0-alpha.2");
    }

    #[test]
    fn opening_the_window_ends_the_wait_after_a_while() {
        const MINUTE: u64 = 60;
        const HOUR: u64 = 60 * MINUTE;
        let updates = Updates::default();
        let checked = |ago: u64| updates.known().checked_at = Some(now() - ago);
        let opened = || updates.opened.notify_one();
        // nobody waits for real: a paused clock jumps to the next thing that happens
        let waited = |meanwhile: &dyn Fn()| {
            run(async {
                tokio::time::pause();
                let begun = tokio::time::Instant::now();
                let an_hour_later = async {
                    tokio::time::sleep(Duration::from_secs(HOUR)).await;
                    meanwhile();
                    std::future::pending::<()>().await
                };
                tokio::select! {
                    _ = updates.wait() => begun.elapsed().as_secs(),
                    _ = an_hour_later => unreachable!(),
                }
            })
        };
        let nothing = || {};

        // without the window it is every 6 hours, or 30 minutes after a failure
        checked(20 * MINUTE);
        assert_eq!(waited(&nothing), 6 * HOUR);
        updates.known().failed = true;
        assert_eq!(waited(&nothing), 30 * MINUTE);
        updates.known().failed = false;

        opened();
        assert_eq!(waited(&nothing), 0);
        // too soon: it goes on waiting, and a later opening still counts
        checked(14 * MINUTE);
        opened();
        assert_eq!(waited(&nothing), 6 * HOUR);
        opened();
        let later = || {
            checked(15 * MINUTE);
            opened();
        };
        assert_eq!(waited(&later), HOUR);
        // the PC slept, or its clock was set back
        checked(10 * HOUR);
        opened();
        assert_eq!(waited(&nothing), 0);
        updates.known().checked_at = Some(now() + HOUR);
        opened();
        assert_eq!(waited(&nothing), 0);

        // an update that is going on, and the reason why one failed, stay as they are
        checked(20 * MINUTE);
        for progress in [Progress::at("downloading"), Progress::failed(Trouble::Offline)] {
            updates.known().update = Some(progress);
            opened();
            assert_eq!(waited(&nothing), 6 * HOUR);
        }
    }

    #[test]
    fn a_version_published_with_the_window_closed_is_found() {
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let origin = serve(move |_, _| match count.fetch_add(1, Ordering::SeqCst) {
            0 => answer(200, "[]"),
            1 => answer(403, "{\"message\":\"rate limit\"}"),
            _ => answer(200, json!([release("99.0.0-alpha.1")]).to_string()),
        });
        let source = Source {
            releases: &origin,
            downloads: DOWNLOADS,
        };
        let (updates, current) = (Updates::default(), installed());
        let moment = || tokio::time::sleep(Duration::from_millis(20));
        let person = async {
            for (check, state) in [(1, "current"), (2, "unavailable"), (3, "available")] {
                while updates.known().checks < check {
                    moment().await;
                }
                assert_eq!(updates.status().state, state);
                // open, close and open again right after a check
                for _ in 0..5 {
                    updates.opened.notify_one();
                    moment().await;
                }
                assert_eq!(asked.load(Ordering::SeqCst) as u64, check);
                updates.known().checked_at = Some(now() - BETWEEN.as_secs());
                if check < 3 {
                    updates.opened.notify_one();
                }
            }
        };
        run(async {
            tokio::select! {
                _ = updates.watch(&source, &current, |_| {}) => unreachable!(),
                done = tokio::time::timeout(Duration::from_secs(20), person) => done.unwrap(),
            }
        });
        assert_eq!(updates.status().latest.as_deref(), Some("99.0.0-alpha.1"));
    }

    #[test]
    fn two_requests_at_once_ask_one_time() {
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let origin = serve(move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(200));
            answer(200, "[]")
        });
        let source = Source {
            releases: &origin,
            downloads: DOWNLOADS,
        };
        let updates = Updates::default();
        let current = installed();
        std::thread::scope(|scope| {
            for _ in 0..2 {
                let status = || run(updates.check(&source, &current, |_| {}));
                scope.spawn(move || assert_eq!(status().state, "current"));
            }
        });
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn no_internet_is_not_an_error() {
        // a port that nothing listens on
        let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/releases", gone.local_addr().unwrap());
        drop(gone);
        let source = Source {
            releases: &address,
            downloads: DOWNLOADS,
        };
        let updates = Updates::default();
        let status = run(updates.check(&source, &installed(), |_| {}));
        assert_eq!((status.state, status.latest), ("unavailable", None));
    }

    #[test]
    fn the_address_is_ours() {
        for address in [SOURCE.releases, SOURCE.downloads] {
            assert!(address.starts_with("https://"));
            assert!(address.contains("/1cedotlol/1ce-desktop/releases"));
        }
        assert_eq!(SOURCE.downloads, DOWNLOADS);
    }
}
