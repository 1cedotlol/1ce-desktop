//! The WAV files that this app keeps on this PC: one folder per beat, the file has its title.
use crate::job_store::write_json;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

pub(crate) struct Wavs(pub(crate) PathBuf);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Saved {
    #[serde(skip)]
    pub(crate) path: PathBuf,
    name: String,
    pub(crate) size: u64,
    pub(crate) sha256: String,
    /// The number that it got on 1CE.
    #[serde(default)]
    pub(crate) online: Option<u64>,
    /// When the file was last written: another time means that somebody changed it.
    modified: u64,
}

fn modified(path: &Path) -> io::Result<(u64, u64)> {
    let file = fs::symlink_metadata(path)?;
    let time = file.modified()?.duration_since(UNIX_EPOCH);
    let time = time.map_or(0, |time| time.as_millis() as u64);
    if file.is_file() {
        Ok((file.len(), time))
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}
/// The same file with another name when the disk can do that, a copy otherwise.
pub(crate) fn link(from: &Path, to: &Path) -> io::Result<()> {
    match fs::remove_file(to) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::hard_link(from, to).or_else(|_| fs::copy(from, to).map(|_| ()))
}

/// The title of the beat as a file name, or a plain one when Windows does not take that.
pub(crate) fn name(title: &str, ending: &str) -> String {
    let title = crate::naming::file_name(title);
    let title: String = title.trim().chars().take(80).collect();
    let name = format!("{}{ending}", title.trim());
    match crate::rename::valid_name(&name) {
        Ok(()) if !title.is_empty() => name,
        _ => format!("Beat{ending}"),
    }
}

impl Wavs {
    /// The WAV of a beat, when it is still the file that this app saved.
    pub(crate) fn find(&self, beat: &str) -> Option<Saved> {
        let folder = self.0.join(beat);
        let saved: Saved = serde_json::from_slice(&fs::read(folder.join("wav.json")).ok()?).ok()?;
        crate::rename::valid_name(&saved.name).ok()?;
        let path = folder.join(&saved.name);
        let same = modified(&path).ok()? == (saved.size, saved.modified);
        same.then_some(Saved { path, ..saved })
    }
    /// Saves the WAV of a beat, over an older one.
    pub(crate) fn keep(
        &self,
        beat: &str,
        title: &str,
        from: &Path,
        sha256: &str,
    ) -> io::Result<Saved> {
        let folder = self.0.join(beat);
        let name = name(title, ".wav");
        let before = self.find(beat);
        if let Some(saved) = &before {
            if saved.sha256 == sha256 && saved.name == name {
                return Ok(saved.clone());
            }
        }
        fs::create_dir_all(&folder)?;
        let (new, path) = (folder.join("new.part"), folder.join(&name));
        link(from, &new)?;
        fs::rename(&new, &path)?;
        let (size, modified) = modified(&path)?;
        let saved = Saved {
            path,
            name,
            size,
            sha256: sha256.into(),
            online: None,
            modified,
        };
        write_json(&folder.join("wav.json"), &saved)?;
        if let Some(before) = before.filter(|before| before.name != saved.name) {
            let _ = fs::remove_file(before.path);
        }
        Ok(saved)
    }
    /// The WAV with this checksum is on 1CE now.
    pub(crate) fn uploaded(&self, beat: &str, sha256: &str, file: u64) {
        if let Some(saved) = self.find(beat).filter(|saved| saved.sha256 == sha256) {
            let online = Some(file);
            let _ = write_json(
                &self.0.join(beat).join("wav.json"),
                &Saved { online, ..saved },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_one_wav_per_beat_with_its_title() {
        let folder = tempfile::tempdir().unwrap();
        let wavs = Wavs(folder.path().join("wavs"));
        let made = folder.path().join("made");
        fs::write(&made, b"one").unwrap();
        assert_eq!(wavs.find("beat"), None);
        let saved = wavs.keep("beat", "angry 140 g @tof", &made, "a").unwrap();
        assert!(saved.path.ends_with("beat/angry 140 g @tof.wav"));
        assert_eq!(wavs.find("beat"), Some(saved.clone()));

        // a send knows whether it is the file that 1CE has
        wavs.uploaded("beat", "other", 6);
        assert_eq!(wavs.find("beat"), Some(saved.clone()));
        wavs.uploaded("beat", "a", 7);
        assert_eq!(wavs.find("beat").unwrap().online, Some(7));

        // the working file goes away, the saved one stays
        fs::remove_file(&made).unwrap();
        assert_eq!(fs::read(&saved.path).unwrap(), b"one");

        // a new title and a new render take the place of the old file
        fs::write(&made, b"other").unwrap();
        let other = wavs.keep("beat", "what? 140", &made, "b").unwrap();
        assert!(other.path.ends_with("beat/what- 140.wav"));
        assert!(!saved.path.exists());

        // somebody changed the file: it is not the WAV of the beat anymore
        fs::write(&other.path, b"other!").unwrap();
        assert_eq!(wavs.find("beat"), None);
    }

    #[test]
    fn a_title_always_makes_a_file_name() {
        assert_eq!(name("a/b: c", " stems.zip"), "a-b- c stems.zip");
        for title in ["", "  ", "CON", "a\u{7}b"] {
            assert_eq!(name(title, ".wav"), "Beat.wav", "{title:?}");
        }
        assert!(name(&"x".repeat(300), ".wav").len() < 100);
    }
}
