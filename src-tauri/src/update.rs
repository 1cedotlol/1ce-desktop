//! Tells the user about a newer version. It reads the public list of releases and, when the user
//! asks, opens the installer in the browser. It never downloads or installs anything by itself.
//! The request carries no account, e-mail, installed version or identifier of this PC.
use crate::{desktop_upload::shell_open, job_store::now};
use reqwest::{header::ACCEPT, Client, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State};

struct Source<'a> {
    /// The list of releases, in the format of the GitHub API.
    releases: &'a str,
    /// Only installers below this address are opened.
    downloads: &'a str,
}
/// Where new versions are published. This is the only place in the app with the address.
const SOURCE: Source = Source {
    releases: "https://api.github.com/repos/1cedotlol/1ce-desktop/releases?per_page=10",
    downloads: "https://github.com/1cedotlol/1ce-desktop/releases/download/",
};
const INSTALLER: &str = "_x64-setup.exe";

const AFTER_OPENING: Duration = Duration::from_secs(10);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const AFTER_FAILURE: Duration = Duration::from_secs(30 * 60);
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
}

#[derive(Default)]
struct Known {
    checking: bool,
    failed: bool,
    newer: Option<Newer>,
    checked_at: Option<u64>,
    checks: u64,
}
#[derive(Default)]
pub(crate) struct Updates {
    known: Mutex<Known>,
    one: tokio::sync::Mutex<()>,
}

fn installed() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the package version is valid")
}

impl Updates {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn status(&self) -> Status {
        let known = self.known();
        let newer = known.newer.as_ref().filter(|_| !known.checking);
        Status {
            state: match () {
                _ if known.checking => "checking",
                _ if newer.is_some() => "available",
                _ if known.failed => "unavailable",
                _ => "current",
            },
            current: installed().to_string(),
            latest: newer.map(|newer| newer.version.to_string()),
            changes: newer.map_or(Vec::new(), |newer| newer.changes.clone()),
            published: newer.and_then(|newer| newer.published.clone()),
            checked_at: known.checked_at,
        }
    }

    /// One check at a time: who asks during a check gets the answer of that check.
    async fn check(&self, source: &Source<'_>, current: &Version, tell: impl Fn(&Status)) -> Status {
        let before = self.known().checks;
        let _one = self.one.lock().await;
        if self.known().checks != before {
            return self.status();
        }
        self.known().checking = true;
        tell(&self.status());
        let list = tokio::time::timeout(LIMIT, fetch(source.releases)).await;
        {
            let mut known = self.known();
            known.checking = false;
            known.checks += 1;
            known.checked_at = Some(now());
            // without an answer, a newer version that was already found stays
            match list.ok().flatten() {
                Some(list) => {
                    known.failed = false;
                    known.newer = newest(list, current, source.downloads);
                }
                None => known.failed = true,
            }
        }
        let status = self.status();
        tell(&status);
        status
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
            let installer = release.assets.iter().find_map(|asset| {
                let address = Url::parse(&asset.browser_download_url).ok()?;
                let ours = address.as_str().starts_with(downloads);
                (ours && asset.name.ends_with(INSTALLER)).then_some(address)
            })?;
            Some(Newer {
                version,
                changes: changes(release.body.as_deref().unwrap_or_default()),
                published: release
                    .published_at
                    .filter(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok()),
                installer,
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

async fn check(app: &AppHandle) -> Status {
    let tell = |status: &Status| {
        let _ = app.emit("update-status", status);
    };
    let updates = app.state::<Updates>();
    updates.check(&SOURCE, &installed(), tell).await
}

/// Checks in the background. Opening the app never waits for it.
pub(crate) fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(AFTER_OPENING).await;
        loop {
            check(&app).await;
            let failed = app.state::<Updates>().known().failed;
            tokio::time::sleep(if failed { AFTER_FAILURE } else { EVERY }).await;
        }
    });
}

#[tauri::command]
pub(crate) fn update_status(updates: State<'_, Updates>) -> Status {
    updates.status()
}

#[tauri::command]
pub(crate) async fn update_check(app: AppHandle) -> Status {
    check(&app).await
}

/// Opens the installer in the browser. The page cannot choose the address.
#[tauri::command]
pub(crate) async fn update_download(updates: State<'_, Updates>) -> Result<(), String> {
    let installer = updates.known().newer.as_ref().map(|newer| newer.installer.clone());
    let installer = installer.ok_or("There is no new version to download.")?;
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

    fn release(version: &str) -> Value {
        let file = format!("1CE.Desktop_{version}_x64-setup.exe");
        json!({
            "tag_name": format!("v{version}"),
            "draft": false,
            "prerelease": version.contains('-'),
            "published_at": "2027-01-05T14:00:00Z",
            "body": "What changed\r\n\r\n- Your **folders** survive a power cut.\r\n- `Exports` are faster.\r\n",
            "assets": [
                { "name": "SHA256SUMS.txt", "browser_download_url": format!("{DOWNLOADS}v{version}/SHA256SUMS.txt") },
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
        for field in ["state", "current", "latest", "changes", "published", "checkedAt"] {
            assert!(sent.get(field).is_some(), "{field}");
        }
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
