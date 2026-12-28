//! Which FL Studio project on this PC is the beat that is on 1CE.
use super::job::Project;
use crate::{render::private::checksum, scanner::inspect_folder};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub(super) struct Wanted {
    pub(super) title: String,
    /// The size and the checksum of the audio on 1CE.
    pub(super) audio: Option<(u64, String)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Match {
    /// The folder has the very same audio file.
    Audio,
    /// The folder has the same name.
    Title,
}

/// The newest project of a folder.
pub(super) fn project(folder: &Path) -> Option<Project> {
    let found = inspect_folder(folder, crate::naming::DEFAULT_TEMPLATE);
    if found.kind != "project" || found.state != "ready" {
        return None;
    }
    Some(Project {
        folder: found.folder,
        expected_file: found.project_file?,
        title: found.folder_name,
    })
}

/// The title without its @producer, for names that differ only there.
fn plain(title: &str) -> String {
    let title = crate::naming::file_name(title).to_lowercase();
    let words = title
        .split_whitespace()
        .filter(|word| !word.starts_with('@'));
    words.collect::<Vec<_>>().join(" ")
}
fn audio_files(folder: &Path) -> impl Iterator<Item = (PathBuf, u64)> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    files.filter_map(|file| {
        let path = file.path();
        let kind = path.extension()?.to_string_lossy().to_lowercase();
        let info = file.metadata().ok()?;
        (info.is_file() && matches!(kind.as_str(), "mp3" | "wav")).then_some((path, info.len()))
    })
}

/// Looks for each beat in the project folders, newest folder first. Only reads.
pub(super) fn find(folders: &[PathBuf], wanted: &[Wanted]) -> Vec<Option<(Project, Match)>> {
    let mut found: Vec<Option<(Project, Match)>> = wanted.iter().map(|_| None).collect();
    let mut names: HashMap<String, &PathBuf> = HashMap::new();
    for folder in folders {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        names.entry(plain(&name)).or_insert(folder);
        for (file, size) in audio_files(folder) {
            let same_size = |wanted: &Wanted| matches!(&wanted.audio, Some((s, _)) if *s == size);
            let open =
                |(wanted, found): (&Wanted, &Option<_>)| found.is_none() && same_size(wanted);
            if !wanted.iter().zip(&found).any(open) {
                continue;
            }
            let Ok(sha) = checksum(&file) else { continue };
            for (wanted, found) in wanted.iter().zip(&mut found) {
                let same = matches!(&wanted.audio, Some((_, wanted)) if *wanted == sha);
                if found.is_none() && same {
                    *found = project(folder).map(|project| (project, Match::Audio));
                }
            }
        }
    }
    for (wanted, found) in wanted.iter().zip(&mut found) {
        let title = plain(&wanted.title);
        if found.is_none() && !title.is_empty() {
            let named = names.get(&title).and_then(|folder| project(folder));
            *found = named.map(|project| (project, Match::Title));
        }
    }
    found
}
