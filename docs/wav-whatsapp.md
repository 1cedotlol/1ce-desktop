# WAV of a beat on 1CE, and WAV by WhatsApp

Two engines that the Studio screen calls with Tauri commands (T213).

## Get WAV (`src/beat_wav/`)

For a beat that 1CE has only as MP3: render its FL Studio project, check that it is the same
beat, add the WAV (and the stems, when the beat has none) to that same beat.

- `find.rs`: the project of each beat. The same audio file in the folder is certain, the same
  name is a guess, anything else is chosen by a person.
- `make.rs`, `render/private.rs`: the hidden export of the Export tab with a private output. The
  project folder is only read, nothing goes to the music folders and nothing is delivered. It uses
  the same single export slot.
- `render/source.rs`, `flp_metadata.rs`: a project that moved still names its old data folder, and FL
  Studio stops on "Invalid project data folder". The private copy gets its own folder there.
- `compare.rs`: loudness over time in 4 bands, new WAV against the audio on 1CE. Below 0.9, or with
  another end, the job stops in `review` and nothing is uploaded until a person decides.
- `render/win32.rs`: FL Studio's notice about a missing plugin or sample is closed on the hidden
  desktop too, where nobody sees it. That job also stops in `review`, whatever the comparison says,
  with the names that FL Studio reported (see "Missing sounds" in `ARCHITECTURE.md`).
  Any other question that nobody can see ends the render after 2 minutes with the reason.
- `add.rs`, `online.rs`: uploads and attaches. What 1CE already has stays. The stems are tied to the
  fingerprint of the MP3.
- `files.rs`: the finished WAV files, in `%LOCALAPPDATA%\1ce-desktop\wavs`.
- `job.rs`, `../job_store.rs`: the saved jobs. Each step is saved before and after, so a retry never
  repeats a render that is still good or an upload.

An MP3 is never used in place of a WAV.

## WhatsApp (`src/whatsapp/`)

The official WhatsApp Web in a window of the app, with its own WebView2 profile
(`%LOCALAPPDATA%\lol.onece.desktop\whatsapp`).

- `window.rs`: the window. It has no capability, so the page cannot call the app. It cannot leave
  WhatsApp; other links open in the normal browser. The app only asks the page whether it shows the
  QR or the chats.
- When a person clicks Document, the app answers the file chooser with the WAV files. Photos and
  other choosers get nothing. The app never presses Send.
- `send.rs`, `work.rs`: one send at a time. The files are copies in
  `%LOCALAPPDATA%\1ce-desktop\sends\<id>`, which go away after the send ended and the window closed.
- `contacts.rs`: names and numbers typed by the person, on this PC only.

## Tests

`cargo test --lib` covers both flows against a stand-in 1CE, without FL Studio, internet or an
account. These are run by hand:

```powershell
# FL Studio of this PC, on a copy that the test makes, against the stand-in 1CE
$env:ONECE_REAL_PROJECT = '<project folder>'
$env:ONECE_REAL_AUDIO = '<the MP3 of that beat on 1CE>'
cargo test --lib -- --ignored --nocapture a_real_project

# The real window on a stand-in page: QR, chats, Document, Photos, disconnect
cargo test --lib --features live-tests -- --nocapture live_tests::the_window
# The official page, up to its QR code. Nobody signs in and nothing is sent
cargo test --lib --features live-tests -- --nocapture live_tests::whatsapp
```

The feature `live-tests` only adds the Windows manifest that a test program with a window needs.
