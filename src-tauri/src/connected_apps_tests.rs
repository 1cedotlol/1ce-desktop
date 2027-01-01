use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;

const SALT: &[u8] = b"0123456789abcdef0123456789abcdef";

fn local(pasta: &str, nome: &str, pai: Option<&str>) -> LocalProject {
    LocalProject {
        pasta: pasta.into(),
        nome: nome.into(),
        pai: pai.map(str::to_string),
        bpm: Some(140.0),
        modificado: Some(1_766_000_000.0),
        audio: true,
    }
}

#[test]
fn project_keys_are_opaque_stable_and_ignore_case_and_slashes() {
    let key = project_key(SALT, r"C:\Users\Someone\Beats\Milk 140");
    assert_eq!(key.len(), 43);
    assert!(key_shape(&key));
    assert_eq!(key, project_key(SALT, "c:/users/someone/beats/milk 140/"));
    assert_ne!(key, project_key(SALT, r"C:\Users\Someone\Beats\Milk 141"));
    assert_ne!(key, project_key(b"another salt", r"C:\Users\Someone\Beats\Milk 140"));
    assert!(!key.contains("Milk") && !key.contains("Someone"));
}

#[test]
fn clean_text_removes_slashes_controls_and_counts_utf16() {
    assert_eq!(clean_text("  a/b\\c\t\nd  ", 50), "a b c d");
    assert_eq!(clean_text("abcdef", 3), "abc");
    // An emoji is two UTF-16 units: it does not fit in the last unit.
    assert_eq!(clean_text("ab😀", 3), "ab");
    assert_eq!(clean_text("ab😀", 4), "ab😀");
    assert_eq!(clean_text("   ", 10), "");
}

#[test]
fn project_list_holds_no_paths_and_drops_the_user_folder() {
    let list = vec![
        local(r"C:\Users\Someone\Beats\Milk 140", "Milk 140", Some("Beats")),
        local(r"C:\Users\Someone\Dark", "Dark/Night", Some("SOMEONE")),
        local(r"D:\Loose", "", Some("D:")),
        local("relative\\folder", "Relative", Some("x")),
        local(r"c:/users/someone/beats/milk 140", "Duplicate", Some("Beats")),
    ];
    let (projects, known) = build_projects(SALT, &list, "someone");
    assert_eq!(projects.len(), 3);
    assert_eq!(known.len(), 3);
    let json = serde_json::to_string(&projects).unwrap();
    assert!(!json.contains('\\') && !json.contains('/'), "{json}");
    assert!(!json.to_lowercase().contains("someone"), "{json}");
    assert!(!json.contains("Users"), "{json}");
    assert_eq!(projects[0].name, "Milk 140");
    assert_eq!(projects[0].folder.as_deref(), Some("Beats"));
    assert_eq!(projects[0].bpm, Some(140.0));
    assert_eq!(projects[0].modified_at.as_deref(), Some("2025-12-17T19:33:20Z"));
    assert!(projects[0].has_audio);
    assert_eq!(projects[1].name, "Dark Night");
    assert_eq!(projects[1].folder, None);
    assert_eq!(projects[2].name, "Untitled project");
    assert_eq!(projects[2].folder, None);
    let first = &known[&projects[0].key];
    assert_eq!(first.folder, r"C:\Users\Someone\Beats\Milk 140");
    assert_eq!(first.title, "Milk 140");
    // The cloud's field names.
    let value = serde_json::to_value(&projects[0]).unwrap();
    for field in ["key", "name", "folder", "bpm", "modifiedAt", "hasAudio"] {
        assert!(value.get(field).is_some(), "{field}");
    }
}

#[test]
fn project_list_filters_bad_numbers_and_caps_the_count() {
    let mut odd = local(r"C:\B\One", "One", None);
    odd.bpm = Some(1000.0);
    odd.modificado = Some(f64::NAN);
    let (projects, _) = build_projects(SALT, &[odd], "");
    assert_eq!(projects[0].bpm, None);
    assert_eq!(projects[0].modified_at, None);
    let many: Vec<LocalProject> = (0..2100)
        .map(|i| local(&format!(r"C:\B\Beat {i}"), &format!("Beat {i}"), None))
        .collect();
    let (projects, known) = build_projects(SALT, &many, "");
    assert_eq!(projects.len(), MAX_PROJECTS);
    assert_eq!(known.len(), MAX_PROJECTS);
    assert_eq!(list_hash(&projects), list_hash(&projects.clone()));
}

#[test]
fn errors_for_the_cloud_never_carry_paths_or_the_user_name() {
    assert_eq!(sanitize("Choose FL Studio in Settings", "x"), FL_SETUP);
    assert_eq!(
        sanitize(r"Selected FLP changed. Scan again. C:\Users\Someone\a.flp", "Someone"),
        "The project changed on this computer. Try again in a moment."
    );
    assert_eq!(
        sanitize("Key inconclusive; choose a scale before final delivery", ""),
        "The key could not be detected. Open 1CE Desktop and choose the key to finish this beat."
    );
    assert_eq!(
        sanitize(crate::desktop_upload::SIGN_IN_AGAIN, ""),
        "The 1CE sign-in in 1CE Desktop expired. Sign in again in Settings."
    );
    let full = "Your 1CE storage is full. Free some space on 1CE and try again.";
    assert_eq!(sanitize(full, ""), full);
    let cleaned = sanitize(r"Cannot copy file: C:\Users\Someone\Beats\x.wav (os error 5)", "Someone");
    assert_eq!(cleaned, "Cannot copy file");
    let cleaned = sanitize("Disk full for someone while writing /tmp/x", "Someone");
    assert!(!cleaned.to_lowercase().contains("someone"), "{cleaned}");
    assert!(!cleaned.contains('/'), "{cleaned}");
    assert_eq!(
        sanitize(r"C:\only\a\path", ""),
        "1CE Desktop could not export this project."
    );
    assert!(sanitize(&"long words ".repeat(50), "").encode_utf16().count() <= 200);
}

#[test]
fn shapes() {
    assert!(uuid_shape("0b8f2c1e-3d4a-4b5c-9d6e-7f8091a2b3c4"));
    assert!(!uuid_shape("0b8f2c1e-3d4a-4b5c-9d6e-7f8091a2b3cg"));
    assert!(!uuid_shape("0b8f2c1e3d4a4b5c9d6e7f8091a2b3c4"));
    assert!(key_shape("abcdEFGH_-12") && !key_shape("short") && !key_shape("has space!"));
    assert!(job_id_shape("0b8f2c1e-3d4a") && !job_id_shape("../x") && !job_id_shape(""));
    assert!(access_shape(&format!("dsk_a_{}", "A".repeat(43))));
    assert!(!access_shape("dsk_r_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"));
    assert!(!access_shape(&format!("dsk_a_{}\r\nX: y", "A".repeat(43))));
    assert_eq!(valid_api("https://api.1ce.lol/").as_deref(), Some("https://api.1ce.lol"));
    assert_eq!(valid_api("http://127.0.0.1:8899").as_deref(), Some("http://127.0.0.1:8899"));
    assert!(valid_api("http://api.1ce.lol").is_none());
    assert!(valid_api("https://user:pw@api.1ce.lol").is_none());
    assert!(valid_api("https://api.1ce.lol/v1").is_none());
    assert!(valid_api("https://api.1ce.lol/?a=1").is_none());
}

#[test]
fn exported_is_not_the_end_of_a_row() {
    assert!(!finished("exported"));
    assert!(!finished("rendering"));
    assert!(!finished("delivering"));
    for state in [
        "delivered",
        "failed",
        "cancelled",
        "delivery_failed",
        "key_failed",
        "incomplete",
    ] {
        assert!(finished(state), "{state}");
    }
    assert!(busy_error("An export batch is already running"));
    assert!(busy_error("Another queue operation is running"));
    assert!(!busy_error("Choose FL Studio in Settings"));
}

fn row(state: &str, message: &str) -> jobs::ExportJob {
    serde_json::from_value(json!({
        "folder": r"C:\B\One",
        "state": state,
        "message": message,
        "output": null,
        "audioExported": false,
        "uploadReady": false,
        "keyAnalysis": null,
        "keyProgress": null,
        "delivery": null,
    }))
    .unwrap()
}

#[test]
fn results_follow_the_row_and_the_upload() {
    let id = "0b8f2c1e-3d4a-4b5c-9d6e-7f8091a2b3c4".to_string();
    let mut beat = Uploaded {
        id: id.clone(),
        reused: false,
        stems: true,
        note: None,
    };
    let result = |beat: &Uploaded| {
        let upload = Ok(beat.clone());
        let result = row_result("k", Some(&row("delivered", "")), Some(&upload), "");
        serde_json::to_value(result).unwrap()
    };
    assert_eq!(
        result(&beat),
        json!({"key": "k", "status": "uploaded", "beatId": id})
    );
    // the beat is there without its stems, and Claude or ChatGPT hears why
    (beat.stems, beat.note) = (false, Some("No stems.".into()));
    assert_eq!(
        result(&beat),
        json!({"key": "k", "status": "uploaded", "beatId": id, "error": "No stems."})
    );
    let failed = row_result("k", Some(&row("delivered", "")), Some(&Err("Nope".into())), "");
    assert_eq!(failed.status, "failed");
    assert_eq!(row_result("k", Some(&row("cancelled", "")), None, "").status, "skipped");
    assert_eq!(row_result("k", Some(&row("delivered", "")), None, "").status, "skipped");
    let key = row_result("k", Some(&row("delivery_failed", "Key inconclusive; choose")), None, "");
    assert_eq!(key.status, "failed");
    assert!(key.error.unwrap().contains("key could not be detected"));
    assert_eq!(
        row_result("k", Some(&row("rendering", "")), None, "").error.as_deref(),
        Some("Export did not finish")
    );
    assert_eq!(row_result("k", None, None, "").status, "failed");
}

#[test]
fn a_beat_with_missing_sounds_is_not_uploaded_and_says_which() {
    let mut row = row("incomplete", "");
    row.missing = Some(crate::render::missing::Missing {
        plugins: vec!["Clarity".into()],
        samples: vec!["KICK - LOUD @MAKER.wav".into()],
        more: 0,
    });
    let result = row_result("k", Some(&row), None, "");
    assert_eq!(result.status, "failed");
    let error = result.error.unwrap();
    assert!(error.starts_with(INCOMPLETE), "{error}");
    assert!(error.contains("could not open Clarity and did not find KICK - LOUD @MAKER.wav"));
    assert!(error.encode_utf16().count() <= 200, "{error}");
}

#[test]
fn settings_default_on_and_repair_bad_values() {
    let settings: Settings = serde_json::from_str("{}").unwrap();
    assert!(settings.accepts_exports);
    assert_eq!(settings.format, "both");
    let settings: Settings =
        serde_json::from_str(r#"{"acceptsExports":false,"format":"flac","template":"{name}"}"#)
            .unwrap();
    let settings = settings.normalized();
    assert!(!settings.accepts_exports);
    assert_eq!(settings.format, "both");
    assert_eq!(settings.template, crate::naming::DEFAULT_TEMPLATE);
    assert!(valid_template("{name} {key}") && !valid_template("{name}\n{key}"));
}

/// Answers each request with the next canned reply and hands back what it received.
fn mock(replies: Vec<String>) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut data = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let n = stream.read(&mut buffer).unwrap();
                data.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&data).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if data.len() >= end + 4 + length || n == 0 {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            sender.send(String::from_utf8_lossy(&data).to_string()).unwrap();
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    (address, receiver)
}

fn reply(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    )
}

#[test]
fn cloud_calls_use_only_the_bearer_token_and_map_errors() {
    let (api, received) = mock(vec![
        reply("200 OK", "", r#"{"ok":true,"pollAfterSeconds":5}"#),
        reply("409 Conflict", "", r#"{"code":"desktop_agent_required"}"#),
        reply("409 Conflict", "", r#"{"code":"other"}"#),
        reply("401 Unauthorized", "", r#"{"code":"desktop_session_expired"}"#),
        reply("429 Too Many Requests", "Retry-After: 7\r\n", "{}"),
        reply("404 Not Found", "", "{}"),
        reply("200 OK", "", ""),
    ]);
    let cloud = Cloud::new(&api).unwrap();
    let token = format!("dsk_a_{}", "A".repeat(43));
    let run = |method: Method, route: &str, body: Option<Value>| {
        tauri::async_runtime::block_on(cloud.send(method, route, &token, body.as_ref()))
    };
    let body = json!({"acceptsExports": true, "appVersion": "0.2.0", "projects": []});
    let first = run(Method::PUT, "/api/desktop/agent", Some(body.clone())).unwrap();
    assert_eq!(first["pollAfterSeconds"], 5);
    let request = received.recv().unwrap();
    let lower = request.to_lowercase();
    assert!(request.starts_with("PUT /api/desktop/agent HTTP/1.1"), "{request}");
    assert!(request.contains(&format!("authorization: Bearer {token}")) || lower.contains(&format!("authorization: bearer {}", token.to_lowercase())));
    assert!(!lower.contains("\r\norigin:") && !lower.contains("\r\ncookie:"), "{request}");
    assert!(lower.contains("user-agent: 1ce-desktop/"));
    let sent: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(sent, body);

    let next = || run(Method::POST, "/api/desktop/jobs/next", Some(json!({})));
    assert_eq!(next(), Err(CloudError::AgentRequired));
    assert_eq!(next(), Err(CloudError::Http(409)));
    assert_eq!(next(), Err(CloudError::Expired));
    assert_eq!(next(), Err(CloudError::RateLimited(7)));
    assert_eq!(next(), Err(CloudError::NotFound));
    assert_eq!(next(), Ok(json!({})));
}
