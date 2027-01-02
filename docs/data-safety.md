# Data safety and the new version notice

## What is protected

| Data | File | Kept by |
| --- | --- | --- |
| Sign-in and connected accounts (encrypted by Windows) | `contas.json` | `studio/guarda.py` |
| Folders, name signatures and other Studio settings | `config.json` | `studio/guarda.py` |
| Pitch, name review, songs, stems review, transfers | `pitch.json`, `nomes.json`, `musicas.json`, `stems-*.json`, `migracao.json` | `studio/guarda.py` |
| Posts, templates and view settings of the window | `tela.json` (copy of `localStorage`) | `studio/index.html`, `/api/tela` |
| Export settings, Timer history, connected apps, Tasks bar | `export-config.json`, `production-timer.json`, `connected-apps*`, `task-overlay.json` | `src-tauri/src/safe_file.rs` |

The last ready Beats list (`acervo.json`) is not in this table: it is only a copy of what the folders and the services answered, so a damaged one is ignored and the next read makes it again.

The Studio files are in `%LOCALAPPDATA%\lol.onece.desktop\studio\dados`. The others are in `%APPDATA%\lol.onece.desktop`. Both are outside the installation folder, so an update does not touch them.

## Rules

1. A write is all or nothing: temporary file, flush to disk, then replace. A power cut leaves the old file or the new one, never half of it.
2. Each file has an equal copy beside it (`.bak`).
3. A file that does not open comes back from the copy, and the app shows a notice. With no good copy, the app starts empty and says so. It never resets in silence.
4. A damaged file is not thrown away: it becomes `<name>.damaged-<date>`. Only the last three of each are kept.
5. A file that another program is holding is not an empty file. The app waits up to two seconds, then uses the copy or shows an error. Nothing is replaced.
6. Reads and writes of the same process take turns. On Windows, replacing a file that another thread is reading fails with "access denied".

## Sign-in

The 1CE refresh token works only once. Going back to an old one ends the session on the server, so an old copy is worse than no copy.

- `contas.json` has a number (`n`) that goes up on every write. The reader looks at the file, the copy, a temporary file left by a crash, and memory. The highest number wins.
- The copy is written first, then the file. At any point where the app stops, one of them has the newest token.
- If neither file accepts the write, the token stays valid in memory and the next read tries to save it again.
- The copy and the damaged files hold the same bytes as the original: encrypted by Windows for this user. Signing out removes the session from both files and deletes the damaged ones.

One gap is outside this app: if the PC turns off after the server answers and before the first write, or the answer is lost on the way, the old token is already spent and the user has to sign in again.

## Saved Beats list

The Beats tab opens with the last ready list and reads everything again behind it.

- `GET /api/acervo?salvo=1` answers from `acervo.json`, with no network: `{beats, fontes, lido}`, or `{"beats": null}` when there is none. `lido` is when that read started, in epoch seconds.
- `GET /api/acervo` reads the folders, 1CE, Google Drive and Samply again, at the same time, then saves. Traktrain keeps its list for 10 minutes because accounts there have a monthly limit.
- When a service fails, its last good beats stay in the list and the error goes in `fontes`. Traktrain with an error never marks a beat as missing.
- The list belongs to one 1CE account. Signing out or changing the account deletes the file before the app answers. Disconnecting a service removes its beats. A read that was already running is thrown away and done again.
- The file has no keys, tokens, e-mail or links, only names and ids. The account is stored as a hash.

## Notices

Each notice is a small file in `%APPDATA%\lol.onece.desktop\notices` with what was affected, `restored` or `lost`, and the time. It stays until the user clicks **Got it**, even if the app closes before that. The sentences are in `src-tauri/src/notices.rs`.

## Updates

An update only runs after a click, never in the middle of work, and ends with the new version or with the old one as it was. See [Updates](updates.md).

## Tests

```powershell
python tests/studio_guarda_test.py
python -I tests/studio_acervo_test.py
node --experimental-strip-types --test tests/window-copy.test.mjs tests/update-and-recovery-screen.test.mjs
cargo test --manifest-path src-tauri/Cargo.toml
```
