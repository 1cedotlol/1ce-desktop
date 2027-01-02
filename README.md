# 1CE Desktop v2

Windows-first local workflow for FL Studio producers, built with Tauri 2, Rust, React and TypeScript.

**Version: 0.2.0-alpha.25.** The main window is the 1CE Studio: real beats from the folders you choose, beat review, export, and the production Timer in one place. Musical key detection is experimental. Samply, Google Drive and other storage providers are added by the user. Traktrain can be added with a read-only API key: Beats then shows which beats are on Traktrain and which are not, and the app never changes anything there. Beats opens at once with the last saved list and refreshes it in the background, and a Stems column and filter say which projects have stems, can export them or miss sounds or plugins. "Sign in with 1CE" uses the same account as 1ce.lol: the browser signs in and hands this PC its own renewable session, encrypted by Windows (a pasted 1CE API key still works as an alternative). Once signed in, the user can pick beat files in Google Drive through 1CE (only the picked files, nothing to install). Whole Google Drive folders are still read through the Google Drive for desktop app (Drive mounted as a disk such as `G:`), with no key. The app tells the user when there is a newer version and, with one click, downloads, verifies, installs and opens it again; nothing is installed without the click. See [Updates](docs/updates.md). 1CE Library and licensing are pending.

## 1CE Studio

- The Studio source lives in `studio/` (Python standard library plus one `index.html`). `npm run studio:sync` copies it into the installer; `npm run tauri build` does this automatically.
- The app starts it with `pythonw.exe` (Python 3.10 or newer, or the path in `ONECE_STUDIO_PYTHON`) on `127.0.0.1:8795` and shows it in the main window. Studio data stays in the user's profile, never in the repo.
- New installs start with no beat folders; choose them in the Studio settings.
- Sign-in, folders and settings have a copy and come back after a power cut or a damaged file. See [Data safety](docs/data-safety.md).

## Beat Review

- Select a beat in the Organize queue. Beat Review remembers the prior selection and compares local WAV/MP3 audio with the newest version in a matching Samply stack. Choose the local audio and Samply track when there is more than one possible match.
- Smart Rename keeps the name editable. It can use the selected FLP's tempo and suggest an unused English title when the filename contains only metadata. Find Key analyzes the selected local audio and adds the estimate only if you choose it.
- Confirm one operation at a time. Local rename affects the selected FLP and audio in the project folder, or the standalone audio file. Samply rename changes the selected version's display title. Sending requires local audio and a project or folder without a matching beat.
- Set a dedicated Samply API token in the Desktop process environment as `SAMPLY_API_TOKEN` before launch. It is used by native requests to the Samply API. The review panel running on port 8765 is independent. Players and upload support WAV and MP3 up to 96 MiB. If a send cannot be confirmed, check Samply before attempting to send the same audio again.

## Current workflow

1. Drop project folders onto the Beat queue. The newest top-level `.flp` is selected by modification time; equal timestamps use a deterministic filename tie-breaker.
2. Configure the naming template, FL executable and three destinations in Settings: MP3, Stems + master WAV, and Projects.
3. Edit queue titles if needed. Smart Rename previews the name; **Rename** applies folder and selected-FLP names without per-beat confirmation. Other file contents are preserved.
4. **Export** starts without a confirmation dialog. FL renders sequentially; local key analysis and delivery of a finished beat can overlap the next render.
5. A usable key estimate replaces `{key}` automatically (`F#m`, `F#maj`). An inconclusive result pauses that beat; choose root/mode and **Export with this key** to finish the existing audio without rendering again.
6. Final audio and project copies are verified before the source project folder is removed. Existing destination files are never overwritten.

The queue scrolls within its panel. Rename/Export remain visible. The exported counter counts verified final deliveries, not imported projects or analysis reaching 100%.

## Destinations and file safety

- MP3: `<MP3 destination>/<final name>.mp3` when requested.
- WAV/stems: `<Stems destination>/<final name>/`; master WAV and requested stems share this folder. No separate master directory.
- Project: `<Projects destination>/<final name>/`, with the selected FLP named `<final name>.flp` and other assets preserved.
- Empty top-level `stems` is omitted from delivered projects; populated stems are preserved. No `.1ce-owner` marker is generated in music folders.
- Technical attempts and diagnostics live under `%LOCALAPPDATA%\1ce-desktop\exports`, outside music destinations.
- Export **moves** the project after verifying destinations and the source snapshot. Standalone Rename changes source names without exporting.
- Absolute sample references inside FLPs are not rewritten. Test reopening relocated projects; external samples may need relinking.

## Recovery and internal cleanup

Settings ? **Delivery recovery** opens private export records. Select the relevant `1ce-attempt-*` folder to verify or resume its saved paths. Old attempts in music destinations can be selected manually if compatible with current records.

Interrupted publication can resume while source/configuration still match. Completed source moves can be verified again even after the source is gone. An interruption during source removal may leave `.1ce-moving-*`; preserve it and the `source-move.json` journal for manual inspection. Do not delete or re-export blindly.

After verified source-move completion, only the manifest-checked private `render-input` copy is cleaned. Changed, extra or unmanifested files are retained. Diagnostics, verified processing audio and incomplete attempts are retained for recovery; there is no broad automatic cleanup of past attempts.

## Development on Windows

Install Node.js 22+, Rust/MSVC, Microsoft C++ Build Tools and WebView2. See [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/).

```powershell
npm install --no-fund --no-audit
npm run tauri dev
```

Run only one development instance. Port 1420 is fixed; an existing Vite process must be identified before starting another. `npm run dev` alone is a browser preview without native file/export commands.

```powershell
npm run build
cargo test --manifest-path src-tauri/Cargo.toml
```

Real FL tests are ignored by default and require explicit disposable fixtures. Never run them against production music folders.

## Known limits

- Key estimates are uncalibrated. SPENDALL is reported by the user as D# minor; the detector previously returned A# major and currently remains inconclusive on that retained export. Do not treat estimates as certified musical truth.
- FL/plugin compatibility, listening acceptance, power loss, cross-drive behavior and real-project sample references need broader validation.
- Selected queue folders/jobs are not a persistent library. Internal journals support delivery recovery, not automatic restoration of the entire UI queue.
- The Organize review can send explicitly selected audio to Samply. The separate Upload tab and downstream publishing through 1CE remain pending.
- Local development changes are not automatically a GitHub release or distributed installer.

## Documentation

- [Architecture and safety contract](docs/ARCHITECTURE.md)
- [Roadmap and remaining gates](docs/ROADMAP.md)
- [Development workflow](docs/WORKFLOW.md)
- [Validation evidence](docs/VALIDATION.md)
- [Data safety and the new version notice](docs/data-safety.md)
