//! Downloads and verifies an update with the updater of Tauri. The address comes from the release
//! that the check found, never from the page. The public key is in tauri.conf.json.
use super::{
    flow::{Package, Step, Trouble},
    Newer,
};
use std::{io, sync::Arc, time::Duration};
use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::{Error, Update, UpdaterExt};
use tokio::sync::Notify;

/// For the small file that describes the update.
const SEARCH: Duration = Duration::from_secs(20);
/// Without one more piece of the download for this long, it stopped.
const SILENCE: Duration = Duration::from_secs(20);

struct Ready {
    update: Update,
    bytes: Vec<u8>,
}
impl Package for Ready {
    fn run(&self) -> Trouble {
        // verifies again, writes the installer to a new folder, runs it and ends this process
        let error = self.update.install(&self.bytes).err();
        match error.map(|error| trouble(error, true)) {
            Some(known @ (Trouble::Signature | Trouble::Space)) => known,
            _ => Trouble::Install,
        }
    }
}

fn trouble(error: Error, downloading: bool) -> Trouble {
    match error {
        Error::Minisign(_)
        | Error::Base64(_)
        | Error::SignatureUtf8(_)
        | Error::SignedVersionMismatch { .. }
        | Error::MissingSignedVersion => Trouble::Signature,
        Error::Io(error) if error.kind() == io::ErrorKind::StorageFull => Trouble::Space,
        Error::Io(_) => Trouble::Install,
        // a download that is cut is a decoding error too; a small file that arrives strange is
        // not a matter of the connection
        Error::Reqwest(error) if downloading || !error.is_decode() || error.is_timeout() => {
            Trouble::Offline
        }
        _ => Trouble::Unavailable,
    }
}

/// `before_exit` runs right before the app ends. `None` when `stop` came first.
pub(super) fn fetch<R: Runtime>(
    app: &AppHandle<R>,
    newer: &Newer,
    stop: &Notify,
    step: &mut dyn FnMut(Step),
    before_exit: impl Fn() + Send + Sync + 'static,
) -> Result<Option<Arc<dyn Package>>, Trouble> {
    tauri::async_runtime::block_on(async {
        tokio::select! {
            biased;
            () = stop.notified() => Ok(None),
            ready = download(app, newer, step, before_exit) => ready.map(|ready| Some(Arc::new(ready) as _)),
        }
    })
}

async fn download<R: Runtime>(
    app: &AppHandle<R>,
    newer: &Newer,
    step: &mut dyn FnMut(Step),
    before_exit: impl Fn() + Send + Sync + 'static,
) -> Result<Ready, Trouble> {
    let manifest = newer.manifest.clone().ok_or(Trouble::Unavailable)?;
    let failed = |error| trouble(error, false);
    let builder = app.updater_builder().endpoints(vec![manifest]);
    let updater = builder
        .map_err(failed)?
        // opens the app again without the arguments of this run, which could repeat an export
        .restart_after_install(false)
        .installer_arg("/R")
        .on_before_exit(before_exit)
        .configure_client(|client| client.connect_timeout(SILENCE).read_timeout(SILENCE))
        .build()
        .map_err(failed)?;
    let found = tokio::time::timeout(SEARCH, updater.check()).await;
    let found = found.map_err(|_| Trouble::Offline)?.map_err(failed)?;
    // the description and the release have to be about the same file
    let same = |update: &Update| {
        update.version == newer.version.to_string() && update.download_url == newer.installer
    };
    let update = found.filter(same).ok_or(Trouble::Unavailable)?;

    let step = std::cell::RefCell::new(step);
    let mut done = 0;
    let bytes = update.download(
        |size, total| {
            done += size as u64;
            (step.borrow_mut())(Step::Got { done, total });
        },
        || (step.borrow_mut())(Step::Checking),
    );
    let bytes = bytes.await.map_err(|error| trouble(error, true))?;
    Ok(Ready { update, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand_in::{serve, Answer};
    use serde_json::{json, Value};
    use std::io::{Read, Write};
    use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime};

    const NEW: &str = "99.0.0-alpha.1";

    fn made(field: &str) -> String {
        let all: Value = serde_json::from_str(include_str!("test-signatures.json")).unwrap();
        all[field].as_str().unwrap().into()
    }
    /// An app with the updater as in tauri.conf.json, but with the key and the server of the test.
    fn app() -> tauri::App<MockRuntime> {
        let mut context = mock_context(noop_assets());
        let mut config = real()["plugins"]["updater"].clone();
        config["pubkey"] = json!(made("publicKey"));
        config["dangerousInsecureTransportProtocol"] = json!(true);
        context.config_mut().plugins.0.insert("updater".into(), config);
        let plugin = tauri_plugin_updater::Builder::new().build();
        mock_builder().plugin(plugin).build(context).unwrap()
    }
    fn real() -> Value {
        serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap()
    }
    fn newer(origin: &str) -> Newer {
        let address = |file: &str| format!("{origin}/{file}").parse().unwrap();
        Newer {
            installer: address("setup.exe"),
            manifest: Some(address("latest.json")),
            ..Newer::sample(NEW)
        }
    }
    fn manifest(origin: &str, version: &str, file: &str, signature: &str) -> String {
        let one = json!({ "url": format!("{origin}/{file}"), "signature": made(signature) });
        json!({ "version": version, "platforms": { "windows-x86_64": one } }).to_string()
    }
    fn ok(body: impl Into<Vec<u8>>) -> Option<Answer> {
        Some(Answer {
            status: 200,
            head: String::new(),
            body: body.into(),
        })
    }
    /// A release with these two answers.
    fn release(
        describe: impl Fn(&str) -> Option<Answer> + Send + 'static,
        installer: impl Fn() -> Option<Answer> + Send + 'static,
    ) -> Newer {
        newer(&serve(move |request, origin| {
            assert!(request.access.is_empty() && request.body.is_empty());
            match request.path.as_str() {
                "/latest.json" => describe(origin),
                "/setup.exe" => installer(),
                other => panic!("{other}"),
            }
        }))
    }
    fn signed(signature: &'static str) -> Newer {
        let describe = move |origin: &str| ok(manifest(origin, NEW, "setup.exe", signature));
        release(describe, || ok(made("installer")))
    }
    fn get(newer: &Newer) -> Result<Option<Arc<dyn Package>>, Trouble> {
        let app = app();
        fetch(app.handle(), newer, &Notify::new(), &mut |_| {}, || {})
    }
    fn trouble_of(newer: &Newer) -> Option<Trouble> {
        get(newer).err()
    }

    #[test]
    fn takes_only_a_file_signed_for_this_version() {
        let app = app();
        let (mut last, mut checked) = ((0, None), false);
        let mut step = |step: Step| match step {
            Step::Got { done, total } => last = (done, total),
            Step::Checking => checked = true,
        };
        let package = fetch(app.handle(), &signed("good"), &Notify::new(), &mut step, || {});
        assert!(package.ok().flatten().is_some() && checked);
        let size = made("installer").len() as u64;
        assert_eq!(last, (size, Some(size)));

        // a good signature of an older release, or one that says no version, or of another key
        for signature in ["olderVersion", "noVersion", "otherKey", "about"] {
            let trouble = trouble_of(&signed(signature));
            assert_eq!(trouble, Some(Trouble::Signature), "{signature}");
        }
        let describe = |origin: &str| ok(manifest(origin, NEW, "setup.exe", "good"));
        let changed = release(describe, || ok("1CE Desktop test installeR\n"));
        assert_eq!(trouble_of(&changed), Some(Trouble::Signature));
    }

    #[test]
    fn the_description_has_to_be_about_the_release() {
        let describe = |text: fn(&str) -> String| {
            release(move |origin| ok(text(origin)), || panic!("not downloaded"))
        };
        for wrong in [
            describe(|origin| manifest(origin, "99.0.0-alpha.2", "setup.exe", "good")),
            describe(|origin| manifest(origin, "0.0.1", "setup.exe", "good")),
            describe(|origin| manifest(origin, NEW, "other.exe", "good")),
            describe(|_| manifest("https://example.com", NEW, "setup.exe", "good")),
            describe(|_| json!({ "version": NEW, "platforms": {} }).to_string()),
            describe(|_| "<html>Sign in to the hotel Wi-Fi</html>".into()),
        ] {
            assert_eq!(trouble_of(&wrong), Some(Trouble::Unavailable));
        }
        let gone = || {
            Some(Answer {
                status: 404,
                head: String::new(),
                body: b"Not Found".to_vec(),
            })
        };
        let no_description = release(move |_| gone(), || panic!("not downloaded"));
        assert_eq!(trouble_of(&no_description), Some(Trouble::Unavailable));
        let describe = |origin: &str| ok(manifest(origin, NEW, "setup.exe", "good"));
        assert_eq!(trouble_of(&release(describe, gone)), Some(Trouble::Unavailable));
        let bare = Newer {
            manifest: None,
            ..signed("good")
        };
        assert_eq!(trouble_of(&bare), Some(Trouble::Unavailable));
    }

    /// Sends half of the installer, and then `rest` decides.
    fn half(rest: impl Fn() + Send + 'static) -> Newer {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let mut found = newer(&origin);
        let file = origin.clone();
        let describe = move |_: &str| ok(manifest(&file, NEW, "setup.exe", "good"));
        found.manifest = release(describe, || None).manifest;
        std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let all = made("installer");
            let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", all.len());
            stream.write_all((head + &all[..10]).as_bytes()).unwrap();
            rest();
        });
        found
    }

    #[test]
    fn without_internet_it_says_so() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let nobody = newer(&format!("http://{}", free.local_addr().unwrap()));
        drop(free);
        assert_eq!(trouble_of(&nobody), Some(Trouble::Offline));
        // the connection ends before, and in the middle of, the installer
        let describe = |origin: &str| ok(manifest(origin, NEW, "setup.exe", "good"));
        assert_eq!(trouble_of(&release(describe, || None)), Some(Trouble::Offline));
        assert_eq!(trouble_of(&half(|| {})), Some(Trouble::Offline));
    }

    #[test]
    fn stops_in_the_middle() {
        let (app, stop) = (app(), Notify::new());
        // the other half never comes: only the stop ends this
        let slow = half(|| std::thread::sleep(Duration::from_secs(60)));
        let mut step = |_| stop.notify_one();
        let begun = std::time::Instant::now();
        let stopped = fetch(app.handle(), &slow, &stop, &mut step, || {});
        assert!(matches!(stopped, Ok(None)));
        assert!(begun.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn the_app_is_set_to_refuse_other_files() {
        let config = real();
        let updater = &config["plugins"]["updater"];
        assert_eq!(updater["requireSignedVersion"], true);
        assert!(updater["pubkey"].as_str().is_some_and(|key| key.len() > 100));
        // the address is only in `SOURCE`, and always encrypted on the way
        let mut names: Vec<_> = updater.as_object().unwrap().keys().collect();
        names.sort();
        assert_eq!(names, ["pubkey", "requireSignedVersion", "windows"]);
        assert_eq!(config["bundle"]["windows"]["allowDowngrades"], false);
    }
}
