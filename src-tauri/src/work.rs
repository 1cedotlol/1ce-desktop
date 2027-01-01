//! What runs in the app right now. An update closes the app, so it only goes on while nothing
//! runs, and from that moment on nothing new may start.
use std::{
    sync::{Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// What an update waits for, in the order in which the user reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Export,
    Analysis,
    Files,
    Upload,
    Samply,
    WhatsAppSend,
    WhatsAppWindow,
    Pitch,
    Download,
    Timer,
    /// Short work with no name of its own.
    Busy,
}
impl Kind {
    /// The code for the screen, and the sentence for the user.
    pub(crate) fn says(self) -> (&'static str, &'static str) {
        match self {
            Kind::Export => ("export", "An export is running."),
            Kind::Analysis => ("analysis", "An audio analysis is running."),
            Kind::Files => ("files", "Your files are being renamed or moved."),
            Kind::Upload => ("upload", "An upload to 1CE is running."),
            Kind::Samply => ("upload", "An upload to Samply is running."),
            Kind::WhatsAppSend => ("whatsapp", "A WhatsApp send is in progress."),
            Kind::WhatsAppWindow => (
                "whatsapp",
                "The WhatsApp window is open. Check that your files were sent, then close it.",
            ),
            Kind::Pitch => ("pitch", "A Pitch e-mail is being sent."),
            Kind::Download => ("download", "A beat is downloading."),
            Kind::Timer => ("timer", "The Timer is recording. Pause or finish it first."),
            Kind::Busy => (
                "busy",
                "1CE Desktop is still saving something. Try again in a moment.",
            ),
        }
    }
}

pub(crate) const UPDATING: &str = "1CE Desktop is about to update. Try again after it reopens.";

#[derive(Default)]
struct Inner {
    held: bool,
    last: u64,
    running: Vec<(u64, Kind)>,
}
#[derive(Default)]
pub(crate) struct Gate {
    inner: Mutex<Inner>,
    changed: Condvar,
}
static GATE: Gate = Gate {
    inner: Mutex::new(Inner {
        held: false,
        last: 0,
        running: Vec::new(),
    }),
    changed: Condvar::new(),
};

/// Work of the user or of a connected app. Refused while the app is about to close.
pub(crate) fn begin(kind: Kind) -> Result<Running, String> {
    GATE.begin(kind).ok_or_else(|| UPDATING.into())
}
/// The turn of a worker of the app. While the app is about to close, the worker waits here.
pub(crate) fn turn(kind: Kind) -> Running {
    GATE.turn(kind)
}
pub(crate) fn running() -> Vec<Kind> {
    GATE.running()
}
/// Keeps new work out, when nothing runs within `patience`. Else says what runs.
pub(crate) fn hold(patience: Duration) -> Result<Held, Vec<Kind>> {
    GATE.hold(patience)
}

impl Gate {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }
    fn add(&'static self, mut inner: MutexGuard<'_, Inner>, kind: Kind) -> Running {
        inner.last += 1;
        let id = inner.last;
        inner.running.push((id, kind));
        Running { gate: self, id }
    }
    fn begin(&'static self, kind: Kind) -> Option<Running> {
        let inner = self.inner();
        (!inner.held).then(|| self.add(inner, kind))
    }
    fn turn(&'static self, kind: Kind) -> Running {
        let inner = self.inner();
        let open = self.changed.wait_while(inner, |inner| inner.held);
        self.add(open.unwrap_or_else(|error| error.into_inner()), kind)
    }
    fn running(&self) -> Vec<Kind> {
        let mut kinds: Vec<_> = self.inner().running.iter().map(|(_, kind)| *kind).collect();
        kinds.sort();
        kinds.dedup();
        kinds
    }
    fn hold(&'static self, patience: Duration) -> Result<Held, Vec<Kind>> {
        let until = Instant::now() + patience;
        let mut inner = self.inner();
        while inner.held || !inner.running.is_empty() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                drop(inner);
                return Err(self.running());
            }
            let woken = self.changed.wait_timeout(inner, left);
            inner = woken.unwrap_or_else(|error| error.into_inner()).0;
        }
        inner.held = true;
        Ok(Held(self))
    }
}

/// Ends the work when dropped.
pub(crate) struct Running {
    gate: &'static Gate,
    id: u64,
}
impl Running {
    /// The same work goes on as another kind, with no moment in between.
    pub(crate) fn becomes(&self, kind: Kind) {
        let mut inner = self.gate.inner();
        if let Some(mine) = inner.running.iter_mut().find(|(id, _)| *id == self.id) {
            mine.1 = kind;
        }
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.gate.inner().running.retain(|(id, _)| *id != self.id);
        self.gate.changed.notify_all();
    }
}

/// Lets new work in again when dropped.
pub(crate) struct Held(&'static Gate);
impl Drop for Held {
    fn drop(&mut self) {
        self.0.inner().held = false;
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    const SOON: Duration = Duration::from_millis(30);

    fn gate() -> &'static Gate {
        Box::leak(Box::default())
    }

    #[test]
    fn holds_only_while_nothing_runs() {
        let gate = gate();
        let export = gate.begin(Kind::Export).unwrap();
        let other = gate.begin(Kind::Export).unwrap();
        let upload = gate.turn(Kind::Upload);
        assert_eq!(gate.running(), [Kind::Export, Kind::Upload]);
        let refused = gate.hold(SOON).err();
        assert_eq!(refused, Some(vec![Kind::Export, Kind::Upload]));
        // a refused hold keeps nothing out
        drop(gate.begin(Kind::Files).unwrap());
        drop((export, upload));
        other.becomes(Kind::Analysis);
        assert_eq!(gate.hold(SOON).err(), Some(vec![Kind::Analysis]));
        drop(other);
        let held = gate.hold(Duration::ZERO).ok().unwrap();
        assert!(gate.begin(Kind::Files).is_none());
        assert_eq!(gate.hold(SOON).err(), Some(vec![]));
        drop(held);
        assert!(gate.begin(Kind::Files).is_some());
    }

    #[test]
    fn waits_for_short_work() {
        let gate = gate();
        let short = gate.begin(Kind::Busy).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(SOON);
                drop(short);
            });
            assert!(gate.hold(Duration::from_secs(10)).is_ok());
        });
    }

    #[test]
    fn a_worker_waits_until_the_app_stays_open() {
        let gate = gate();
        let started = AtomicBool::new(false);
        let held = gate.hold(Duration::ZERO).ok().unwrap();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let _running = gate.turn(Kind::Export);
                started.store(true, Ordering::SeqCst);
            });
            std::thread::sleep(SOON);
            assert!(!started.load(Ordering::SeqCst) && gate.running().is_empty());
            drop(held);
            worker.join().unwrap();
        });
        assert!(started.load(Ordering::SeqCst) && gate.running().is_empty());
    }
}
