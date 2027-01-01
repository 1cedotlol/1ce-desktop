//! One click on Update, from the first look at the running work to the installer. What touches
//! the app, the internet and the disk is behind `Outside`, so the tests use a stand-in.
use super::{Click, Newer, Progress, Status, Updates};
use crate::work::Kind;
use semver::Version;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Notify;

/// How long until the running work is looked at again.
pub(super) const AGAIN: Duration = Duration::from_secs(2);
/// The screen does not need every piece of the download.
const SHOW_EVERY: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Trouble {
    Offline,
    Unavailable,
    Signature,
    Space,
    Install,
}
impl Trouble {
    pub(super) fn says(self) -> (&'static str, String) {
        let (code, message) = match self {
            Trouble::Offline => (
                "offline",
                "The download stopped. Check your internet and try again.",
            ),
            Trouble::Unavailable => (
                "unavailable",
                "This version could not be downloaded right now. Try again later.",
            ),
            Trouble::Signature => (
                "signature",
                "The downloaded file did not pass the safety check, so it was not installed.",
            ),
            Trouble::Space => (
                "space",
                "There is not enough free space to update. Free up 300 MB and try again.",
            ),
            Trouble::Install => {
                let version = super::installed();
                let message = format!("The update could not be installed. You still have version {version}, and nothing was lost.");
                return ("install", message);
            }
        };
        (code, message.into())
    }
}

/// An installer that was downloaded and passed the signature check.
pub(super) trait Package: Send + Sync {
    /// Closes the app and runs the installer. It only comes back when that did not work.
    fn run(&self) -> Trouble;
}

pub(super) enum Step {
    Got { done: u64, total: Option<u64> },
    Checking,
}

/// Why the app is still open.
pub(super) enum Stopped {
    Blocked(Vec<Kind>),
    Failed(Trouble),
}

pub(super) trait Outside {
    /// The running work that an update would cut.
    fn blocks(&self) -> Vec<Kind>;
    /// There is room for the download and for the new version.
    fn space(&self) -> bool;
    /// Downloads and verifies. `None` when `stop` came first.
    fn fetch(
        &self,
        newer: &Newer,
        stop: &Notify,
        step: &mut dyn FnMut(Step),
    ) -> Result<Option<Arc<dyn Package>>, Trouble>;
    /// Saves everything, closes the Studio and runs the installer.
    fn install(&self, package: &dyn Package, to: &Version) -> Stopped;
}

pub(super) fn go(
    updates: &Updates,
    click: &Click,
    outside: &dyn Outside,
    tell: &dyn Fn(&Status),
    again: Duration,
) {
    let show = |progress: Progress| updates.show(click.turn, progress, tell);
    let blocks = outside.blocks();
    if !blocks.is_empty() {
        return wait(updates, click, outside, tell, again, blocks);
    }
    let stopped = match ready(updates, click, outside, tell) {
        Err(trouble) => Stopped::Failed(trouble),
        Ok(None) => return,
        Ok(Some(package)) => {
            // from here on it cannot be cancelled
            if !show(Progress::at("installing")) {
                return;
            }
            outside.install(&*package, &click.newer.version)
        }
    };
    match stopped {
        Stopped::Blocked(blocks) => wait(updates, click, outside, tell, again, blocks),
        Stopped::Failed(trouble) => {
            show(Progress::failed(trouble));
        }
    }
}

/// The verified package, downloaded now or kept from a click that found running work.
fn ready(
    updates: &Updates,
    click: &Click,
    outside: &dyn Outside,
    tell: &dyn Fn(&Status),
) -> Result<Option<Arc<dyn Package>>, Trouble> {
    if !outside.space() {
        return Err(Trouble::Space);
    }
    if let Some(package) = updates.take_kept(&click.newer.version) {
        return Ok(updates.keep(click, &package).then_some(package));
    }
    let mut shown: Option<Instant> = None;
    let mut step = |step: Step| {
        let progress = match step {
            Step::Checking => Progress::at("verifying"),
            Step::Got { .. } if shown.is_some_and(|at| at.elapsed() < SHOW_EVERY) => return,
            Step::Got { done, total } => {
                shown = Some(Instant::now());
                Progress {
                    done,
                    total,
                    ..Progress::at("downloading")
                }
            }
        };
        updates.show(click.turn, progress, tell);
    };
    let package = outside.fetch(&click.newer, &click.stop, &mut step)?;
    Ok(package.filter(|package| updates.keep(click, package)))
}

/// Shows what runs until it ends. It does not install by itself: that takes another click.
fn wait(
    updates: &Updates,
    click: &Click,
    outside: &dyn Outside,
    tell: &dyn Fn(&Status),
    again: Duration,
    mut blocks: Vec<Kind>,
) {
    if blocks.is_empty() {
        blocks.push(Kind::Busy);
    }
    while !blocks.is_empty() {
        if !updates.show(click.turn, Progress::blocked(&blocks), tell) {
            return;
        }
        std::thread::sleep(again);
        blocks = outside.blocks();
    }
    updates.end(click.turn, tell);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::Known;
    use std::{
        cell::RefCell,
        collections::VecDeque,
        sync::atomic::{AtomicUsize, Ordering},
    };

    const SOON: Duration = Duration::from_millis(5);
    const NEW: &str = "99.0.0-alpha.1";

    struct File;
    impl Package for File {
        fn run(&self) -> Trouble {
            Trouble::Install
        }
    }

    /// A stand-in for the app: each answer is used once, and an empty list is the good case.
    #[derive(Default)]
    struct Scene {
        blocks: RefCell<VecDeque<Vec<Kind>>>,
        full: bool,
        fetch: RefCell<VecDeque<Trouble>>,
        install: RefCell<VecDeque<Stopped>>,
        fetched: AtomicUsize,
        installed: AtomicUsize,
        /// Runs in the middle of the download, as a click of the user would.
        during: Option<Box<dyn Fn()>>,
    }
    impl Outside for Scene {
        fn blocks(&self) -> Vec<Kind> {
            self.blocks.borrow_mut().pop_front().unwrap_or_default()
        }
        fn space(&self) -> bool {
            !self.full
        }
        fn fetch(
            &self,
            newer: &Newer,
            _: &Notify,
            step: &mut dyn FnMut(Step),
        ) -> Result<Option<Arc<dyn Package>>, Trouble> {
            assert_eq!(newer.version.to_string(), NEW);
            self.fetched.fetch_add(1, Ordering::SeqCst);
            for done in [25, 50, 100] {
                let total = Some(100);
                step(Step::Got { done, total });
            }
            if let Some(during) = &self.during {
                during();
            }
            if let Some(trouble) = self.fetch.borrow_mut().pop_front() {
                return Err(trouble);
            }
            step(Step::Checking);
            Ok(Some(Arc::new(File)))
        }
        fn install(&self, package: &dyn Package, to: &Version) -> Stopped {
            assert_eq!(to.to_string(), NEW);
            self.installed.fetch_add(1, Ordering::SeqCst);
            let planned = self.install.borrow_mut().pop_front();
            planned.unwrap_or_else(|| Stopped::Failed(package.run()))
        }
    }
    impl Scene {
        fn counts(&self) -> (usize, usize) {
            let count = |of: &AtomicUsize| of.load(Ordering::SeqCst);
            (count(&self.fetched), count(&self.installed))
        }
    }

    fn found() -> Updates {
        let updates = Updates::default();
        *updates.known() = Known {
            newer: Some(Newer::sample(NEW)),
            ..Known::default()
        };
        updates
    }
    /// The phases that the screen gets, with the code of each block or error.
    fn words(status: &Status) -> String {
        let Some(progress) = &status.update else {
            return "none".into();
        };
        let codes: Vec<_> = progress.blocks.iter().chain(&progress.error).map(|say| say.code).collect();
        [vec![progress.phase], codes].concat().join(" ")
    }
    fn click(updates: &Updates, scene: &Scene) -> Vec<String> {
        let seen = RefCell::new(Vec::new());
        let tell = |status: &Status| seen.borrow_mut().push(words(status));
        let click = updates.click(tell).expect("the button works");
        go(updates, &click, scene, &tell, SOON);
        seen.into_inner()
    }

    #[test]
    fn downloads_verifies_and_installs() {
        let (updates, scene) = (found(), Scene::default());
        let seen = click(&updates, &scene);
        assert_eq!(
            seen,
            ["downloading", "downloading", "verifying", "installing", "failed install"]
        );
        assert_eq!(scene.counts(), (1, 1));
        // after a failure the button works again, from the start
        assert_eq!(click(&updates, &scene), seen);
        assert_eq!(scene.counts(), (2, 2));
        let status = updates.status();
        assert_eq!((status.state, status.can_install), ("available", true));
        assert!(words(&status).starts_with("failed"));
    }

    #[test]
    fn running_work_comes_first_and_nothing_is_downloaded() {
        let (updates, scene) = (found(), Scene::default());
        let both = vec![Kind::Export, Kind::Timer];
        scene.blocks.borrow_mut().extend([both.clone(), both, vec![Kind::Timer]]);
        assert_eq!(
            click(&updates, &scene),
            ["downloading", "blocked export timer", "blocked timer", "none"]
        );
        // the work ended, but only another click installs
        assert_eq!(scene.counts(), (0, 0));
    }

    #[test]
    fn work_that_starts_during_the_download_keeps_the_file() {
        let (updates, scene) = (found(), Scene::default());
        scene.install.borrow_mut().extend([
            Stopped::Blocked(vec![Kind::Upload]),
            Stopped::Blocked(vec![]),
        ]);
        let seen = click(&updates, &scene);
        assert_eq!(seen[3..], ["installing", "blocked upload", "none"]);
        // the verified file is used again; without a known reason the app says that it is busy
        assert_eq!(
            click(&updates, &scene),
            ["downloading", "installing", "blocked busy", "none"]
        );
        assert_eq!(scene.counts(), (1, 2));
        // but not for another version
        assert!(updates.take_kept(&super::super::installed()).is_none());
        assert_eq!(click(&updates, &scene).last().unwrap(), "failed install");
        assert_eq!(scene.counts(), (2, 3));
    }

    #[test]
    fn every_trouble_keeps_the_app_and_says_why() {
        for (trouble, code) in [
            (Trouble::Offline, "failed offline"),
            (Trouble::Unavailable, "failed unavailable"),
            (Trouble::Signature, "failed signature"),
        ] {
            let (updates, scene) = (found(), Scene::default());
            scene.fetch.borrow_mut().push_back(trouble);
            assert_eq!(click(&updates, &scene), ["downloading", "downloading", code]);
            assert_eq!(scene.counts(), (1, 0), "a bad file never gets to the installer");
        }
        let full = Scene {
            full: true,
            ..Scene::default()
        };
        assert_eq!(click(&found(), &full), ["downloading", "failed space"]);
        assert_eq!(full.counts(), (0, 0));
        let (_, message) = Trouble::Install.says();
        assert!(message.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn cancel_ends_the_download_and_nothing_follows() {
        let updates = Arc::new(found());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cancel = {
            let (updates, seen) = (updates.clone(), seen.clone());
            move || updates.cancel(|status| seen.lock().unwrap().push(words(status)))
        };
        let scene = Scene {
            during: Some(Box::new(cancel)),
            ..Scene::default()
        };
        let tell = |status: &Status| seen.lock().unwrap().push(words(status));
        let click = updates.click(tell).unwrap();
        go(&updates, &click, &scene, &tell, SOON);
        // the file still arrived in full: it is thrown away and the screen hears nothing else
        assert_eq!(*seen.lock().unwrap(), ["downloading", "downloading", "none"]);
        assert_eq!(scene.counts(), (1, 0));
        assert!(updates.take_kept(&click.newer.version).is_none());
        // the stop was left for a download that had not looked yet
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(click.stop.notified());
    }

    #[test]
    fn one_update_at_a_time() {
        let updates = found();
        let nothing = |_: &Status| {};
        let first = updates.click(nothing).unwrap();
        assert!(updates.click(nothing).is_none());
        assert!(updates.show(first.turn, Progress::at("installing"), nothing));
        updates.cancel(nothing);
        assert_eq!(words(&updates.status()), "installing", "too late to cancel");
        assert!(updates.click(nothing).is_none());
        // a second click while it waits takes over from the first
        assert!(updates.show(first.turn, Progress::blocked(&[Kind::Busy]), nothing));
        let second = updates.click(nothing).unwrap();
        assert!(!updates.show(first.turn, Progress::at("installing"), nothing));
        updates.end(first.turn, nothing);
        assert_eq!(words(&updates.status()), "downloading");
        assert!(updates.show(second.turn, Progress::at("verifying"), nothing));

        // without the files of the release there is nothing to install here
        let updates = found();
        updates.known().newer.as_mut().unwrap().manifest = None;
        assert!(!updates.status().can_install);
        assert!(updates.click(nothing).is_none());
        assert!(Updates::default().click(nothing).is_none());
    }
}
