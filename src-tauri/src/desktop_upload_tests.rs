use super::*;

#[test]
fn callback_accepts_only_the_exact_loopback_request_and_state() {
    let state = random_parameter().unwrap();
    let code = random_parameter().unwrap();
    assert_ne!(state, code);
    let request = format!(
        "GET /callback?code={code}&state={state} HTTP/1.1\r\nHost: 127.0.0.1:43210\r\n\r\n"
    );
    assert_eq!(callback_code(&request, 43210, &state), Some(code));
    assert!(callback_code(&request, 43211, &state).is_none());
    assert!(callback_code(&request, 43210, &random_parameter().unwrap()).is_none());
    assert!(callback_code(
        &request.replace("/callback?", "/callback?state=extra&"),
        43210,
        &state
    )
    .is_none());
    assert!(callback_code(
        &request.replace("Host: ", "Host: other\r\nHost: "),
        43210,
        &state
    )
    .is_none());
}

#[test]
fn signed_upload_targets_are_limited_to_https_r2() {
    assert!(storage_url("https://account.r2.cloudflarestorage.com/data?signature=mock").is_ok());
    for rejected in [
        "http://account.r2.cloudflarestorage.com/data",
        "https://account.r2.cloudflarestorage.com.example.test/data",
        "https://x@account.r2.cloudflarestorage.com/data",
        "https://account.r2.cloudflarestorage.com:8443/data",
        "https://account.r2.cloudflarestorage.com/data#fragment",
    ] {
        assert!(storage_url(rejected).is_err());
    }
}

#[test]
fn retry_record_binds_the_audio_to_the_started_account() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("journal.json");
    let mut journal = Journal::load(&path, 10).unwrap();
    let metadata = FileMetadata {
        kind: "audio",
        name: "fixture.mp3".into(),
        content_type: "audio/mpeg",
        size: 100,
        sha256: "mock".into(),
    };
    journal.record(&path, &metadata, 20, false).unwrap();
    journal.record(&path, &metadata, 21, true).unwrap();
    assert!(Journal::load(&path, 11).is_err());
    let asset = Journal::load(&path, 10).unwrap().audio.unwrap();
    assert_eq!(
        (asset.id, asset.sha256.as_str(), asset.ready),
        (21, "mock", true)
    );
}

fn fake_access(token: &str) -> StudioAccess {
    StudioAccess {
        token: token.into(),
        api: "https://api.1ce.lol".into(),
        account: "acct".into(),
    }
}

#[test]
fn studio_sign_in_reply_is_checked_before_use() {
    let token = format!("dsk_a_{}", "A".repeat(43));
    let ok = json!({"token": token, "api": "https://api.1ce.lol/", "conta": "ab12-CD!"});
    let access = studio_access_from(200, &ok).ok().unwrap();
    assert_eq!(access.token, token);
    assert_eq!(access.api, "https://api.1ce.lol");
    assert_eq!(access.account, "ab12CD");
    for status in [401, 409] {
        assert_eq!(studio_access_from(status, &ok).err().unwrap(), SIGN_IN);
    }
    assert!(studio_access_from(503, &ok).is_err());
    let refresh =
        json!({"token": format!("dsk_r_{}", "A".repeat(43)), "api": "https://api.1ce.lol"});
    assert!(studio_access_from(200, &refresh).is_err());
    let plain_http = json!({"token": token, "api": "http://api.1ce.lol"});
    assert!(studio_access_from(200, &plain_http).is_err());
}

#[test]
fn signed_in_upload_renews_a_refused_token_once() {
    tauri::async_runtime::block_on(async {
        let asked = std::cell::RefCell::new(Vec::new());
        let sent = std::cell::RefCell::new(Vec::new());
        let beat = with_studio_access(
            |old| {
                asked.borrow_mut().push(old);
                let n = asked.borrow().len();
                async move { Ok::<_, String>(fake_access(&format!("token-{n}"))) }
            },
            |access| {
                sent.borrow_mut().push(access.token.clone());
                async move {
                    if access.token == "token-1" {
                        Err::<BeatResponse, String>(
                            "1CE authorization expired. Reconnect the same account and retry."
                                .into(),
                        )
                    } else {
                        Ok(BeatResponse {
                            id: "beat".into(),
                            reused: true,
                        })
                    }
                }
            },
        )
        .await
        .unwrap();
        assert_eq!((beat.id.as_str(), beat.reused), ("beat", true));
        assert_eq!(*asked.borrow(), vec![None, Some("token-1".to_string())]);
        assert_eq!(*sent.borrow(), vec!["token-1", "token-2"]);

        let calls = std::cell::Cell::new(0);
        let error = with_studio_access(
            |_| async { Ok::<_, String>(fake_access("token")) },
            |_| {
                calls.set(calls.get() + 1);
                async {
                    Err::<BeatResponse, String>(
                        "1CE authorization expired. Reconnect the same account and retry.".into(),
                    )
                }
            },
        )
        .await
        .err()
        .unwrap();
        assert_eq!((error.as_str(), calls.get()), (SIGN_IN_AGAIN, 2));

        let uploads = std::cell::Cell::new(0);
        let signed_out = with_studio_access(
            |_| async { Err::<StudioAccess, String>(SIGN_IN.to_string()) },
            |_| {
                uploads.set(uploads.get() + 1);
                async { Err::<BeatResponse, String>("no upload without a sign-in".into()) }
            },
        )
        .await
        .err()
        .unwrap();
        assert_eq!((signed_out.as_str(), uploads.get()), (SIGN_IN, 0));
    });
}

// Run against the isolated T063 HTTP fixture backed by PostgreSQL and in-memory
// object storage. The ignored test does not start a service in normal test runs.
#[test]
#[ignore = "requires the loopback T063 integration fixture"]
fn t063_upload_reauthorizes_and_reuses_the_private_beat() {
    fn local_storage(value: &str) -> Result<Url, String> {
        let url = Url::parse(value).map_err(|_| "invalid fixture URL")?;
        if url.scheme() != "http"
            || url.host_str() != Some("127.0.0.1")
            || !url.path().starts_with("/fixture/storage/")
        {
            return Err("only fixture storage is allowed".into());
        }
        Ok(url)
    }
    tauri::async_runtime::block_on(async {
        let origin = std::env::var("T062_QA_API").expect("loopback T063 endpoint");
        let url = Url::parse(&origin).unwrap();
        assert_eq!(url.scheme(), "http");
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        assert!(url.port().is_some() && url.path() == "/" && url.query().is_none());
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        let authorize = |client: Client, origin: String| async move {
            let verifier = random_parameter().unwrap();
            let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            let result: serde_json::Value = client
                .post(format!("{origin}/fixture/authorize"))
                .json(&json!({ "codeChallenge": challenge }))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            exchange_token(
                &client,
                &origin,
                result["code"].as_str().unwrap(),
                &verifier,
            )
            .await
            .unwrap()
        };
        let temp = tempfile::tempdir().unwrap();
        let audio_path = temp.path().join("T062 Synthetic.mp3");
        fs::write(
            &audio_path,
            include_bytes!("../tests/fixtures/synthetic-a440.mp3"),
        )
        .unwrap();
        let audio_path = audio_path.to_str().unwrap();
        let retry = temp.path().join("journal.json");
        let first = authorize(client.clone(), origin.clone()).await;
        let old = UploadApi {
            client: client.clone(),
            origin: &origin,
            token: &first.token,
            signed_url: local_storage,
        };
        let mut journal = Journal::load(&retry, first.account).unwrap();
        let error = old
            .upload(
                asset(audio_path, "audio").await.unwrap(),
                &mut journal,
                &retry,
            )
            .await
            .unwrap_err();
        assert!(error.starts_with("1CE authorization expired."), "{error}");
        let pending = journal.audio.unwrap();
        assert!(!pending.ready);
        let second = authorize(client.clone(), origin.clone()).await;
        assert_eq!(second.account, first.account);
        let renewed = UploadApi {
            client: client.clone(),
            origin: &origin,
            token: &second.token,
            signed_url: local_storage,
        };
        let mut journal = Journal::load(&retry, second.account).unwrap();
        let id = renewed
            .upload(
                asset(audio_path, "audio").await.unwrap(),
                &mut journal,
                &retry,
            )
            .await
            .unwrap();
        assert_eq!(id, pending.id);
        let first = renewed
            .create_beat("T062 Synthetic", id, None)
            .await
            .unwrap();
        assert!(!first.reused);
        let repeated = renewed
            .create_beat("T062 Synthetic", id, None)
            .await
            .unwrap();
        assert!(repeated.reused);
        assert_eq!(first.id, repeated.id);
        let counts: serde_json::Value = client
            .get(format!("{origin}/fixture/counts"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            counts,
            json!({"beats": 1, "publications": 0, "files": 1, "puts": 1})
        );
    });
}
