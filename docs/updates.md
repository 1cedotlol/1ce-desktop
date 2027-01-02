# Updates

The app tells the user about a newer version. **Update** downloads it, verifies it, installs it and opens it again. Nothing is downloaded or installed without that click.

## Finding a version

`src-tauri/src/update/mod.rs` reads the public list of releases 10 seconds after opening, every 6 hours, and 30 minutes after a failure. Opening the app never waits for it. Without internet, nothing is shown outside Settings.

Closing the main window leaves the app running, so opening it again also checks, if the last check was 15 minutes ago or more and no update is going on. That time follows the clock of the PC, so it also counts the hours in which the PC slept. Going from one window to another, or back from the taskbar, does not check; **Check now** always does. Everything that shows the main window has to call `show_main_window` (`lib.rs`), which notices that it was closed.

- The address is in one place: the `SOURCE` constant. The release script reads it from there too.
- The list includes pre-releases, which `releases/latest` of GitHub leaves out.
- The requests have no account, e-mail, installed version or identifier.
- Drafts, releases without an installer and versions that are not newer are ignored.
- A release without `latest.json` shows **Download**, which opens the installer in the browser. The same button is the way out when an update fails.

## What happens after the click

1. **Work first** (`flow.rs`). An export, analysis, upload, WhatsApp send, Pitch e-mail, beat download, rename or a recording Timer blocks the update, and the screen says which. Nothing is interrupted, and nothing is installed later without another click.
2. **Download and check** (`package.rs`). The official Tauri updater downloads the installer and only accepts it with a signature of the key in `tauri.conf.json`, made for exactly the announced version. An older file fails even if it was signed.
3. **Save and close** (`close.rs`). New work cannot start from here on. The Studio finishes its writes and closes, the Timer is saved, and `update.json` records the attempt.
4. **Install** (`installer/update.nsh`). The installer keeps a copy of the old program files. If anything fails, it puts them back and opens the old version. It refuses to install an older version over a newer one.
5. **Open again.** The app compares its version with `update.json` and says if it was updated or not.

Sign-in, folders, settings and the Timer are outside the program folder and the installer does not touch them.

## The signing key

The private key signs the releases. An installed app only accepts updates signed with it, so **if it is lost, nobody can update from inside the app again**; if it leaks, someone else could sign one.

- It lives in `%LOCALAPPDATA%\1ce-release\updater`, outside the repository, in a file encrypted with a random password. Windows encrypts the password for the user of that PC.
- It never goes to the repository, CI, a log or a message. It is not the Windows certificate: SmartScreen may still warn on the first installation.
- `Copiar a chave.cmd`, in the same folder, copies the key file to a place the user picks and shows the password to save in a password manager. The two must not be kept together.

```powershell
scripts/updater/key.ps1 -Do restore   # brings the key back from the copy, on this PC or another one
```

Never run `create` again after a version was published: apps with the old public key would refuse every new release.

## Publishing a version

1. Change the version in `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` and `package.json`.
2. Build and sign, on the PC with the key:

   ```powershell
   npm run tauri build
   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/updater/key.ps1 -Do sign
   ```

   The build does not need the key. `sign` refuses to run until the key has a copy.
3. Publish a release with the tag `v<version>`, for example `v0.2.0-alpha.23`, and **both** files of `release/v<version>`: the installer and `latest.json`.
4. Write one `- ` line per change in the text of the release. The notice shows the first six.

Versions up to `0.2.0-alpha.22` do not have the updater: they open the installer in the browser.
