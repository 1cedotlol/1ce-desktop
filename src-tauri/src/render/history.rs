//! What FL Studio found in each project that this app rendered. The Beats tab reads it to say which
//! projects export their stems with nothing missing (`studio/projetos.py`), so it stays after the
//! private folder of the render is gone. One JSON line per render, with the checksum of the FLP
//! instead of its name or folder.
use super::*;

const FILE: &str = "export-results.jsonl";

/// Best effort: without this line the Beats tab only knows less.
pub(super) fn keep(
    project: &integrity::Fingerprint,
    stems: bool,
    missing: Option<&missing::Missing>,
) {
    let _ = exports_private_root()
        .map(|exports| exports.with_file_name(FILE))
        .map(|file| append(&file, project, stems, missing));
}

fn append(
    file: &Path,
    project: &integrity::Fingerprint,
    stems: bool,
    missing: Option<&missing::Missing>,
) -> std::io::Result<()> {
    use std::io::Write;
    let line = serde_json::json!({
        "at": crate::job_store::now(),
        "bytes": project.bytes,
        "sha256": project.sha256,
        "stems": stems,
        "incomplete": missing.is_some(),
        "missing": missing,
    });
    // One write for the whole line, so two renders never mix theirs.
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?
        .write_all(format!("{line}\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_render_adds_one_line_without_the_name_or_the_folder_of_the_project() {
        let root = std::env::temp_dir().join(format!("onece-history-{}", attempt_id()));
        fs::create_dir(&root).unwrap();
        let (file, flp) = (root.join(FILE), root.join("secret beat.flp"));
        fs::write(&flp, b"project").unwrap();
        let project = integrity::fingerprint(&flp, &AtomicBool::new(false)).unwrap();
        let missing = missing::Missing {
            plugins: vec!["Serum".into()],
            samples: vec!["kick.wav".into()],
            more: 2,
        };
        append(&file, &project, true, None).unwrap();
        append(&file, &project, false, Some(&missing)).unwrap();

        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("secret") && !text.contains("onece-history"));
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0]["at"].as_u64().unwrap() > 1_700_000_000);
        assert_eq!(lines[0]["bytes"], 7);
        assert_eq!(lines[0]["sha256"], project.sha256.as_str());
        assert_eq!(lines[0]["stems"], true);
        assert_eq!(lines[0]["incomplete"], false);
        assert!(lines[0]["missing"].is_null());
        assert_eq!(lines[1]["incomplete"], true);
        assert_eq!(
            lines[1]["missing"],
            serde_json::json!({"plugins": ["Serum"], "samples": ["kick.wav"], "more": 2})
        );
        fs::remove_dir_all(root).unwrap();
    }
}
