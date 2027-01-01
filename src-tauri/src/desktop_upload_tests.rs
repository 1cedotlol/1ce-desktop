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
    /// Each sign-in is a new consent, and the fixture ends the first one halfway.
    struct Fixture {
        client: Client,
        origin: String,
        accounts: std::cell::RefCell<Vec<u64>>,
    }
    impl SignIn for Fixture {
        fn access(&self, _: Option<&str>) -> Result<StudioAccess, String> {
            let verifier = random_parameter()?;
            let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            let session = tauri::async_runtime::block_on(async {
                let result: serde_json::Value = self
                    .client
                    .post(format!("{}/fixture/authorize", self.origin))
                    .json(&json!({ "codeChallenge": challenge }))
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                let code = result["code"].as_str().unwrap();
                exchange_token(&self.client, &self.origin, code, &verifier).await
            })?;
            self.accounts.borrow_mut().push(session.account);
            Ok(StudioAccess {
                token: session.token,
                api: self.origin.clone(),
                account: session.account.to_string(),
            })
        }
        fn signed_url(&self) -> fn(&str) -> Result<Url, String> {
            local_storage
        }
    }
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
    let temp = tempfile::tempdir().unwrap();
    let audio = temp.path().join("T062 Synthetic.mp3");
    std::fs::write(
        &audio,
        include_bytes!("../tests/fixtures/synthetic-a440.mp3"),
    )
    .unwrap();
    let from = Fixture {
        client: client.clone(),
        origin: origin.clone(),
        accounts: Default::default(),
    };
    let files = Files::picked("T062 Synthetic", audio.to_str().unwrap(), None).unwrap();
    let first = beat_upload::upload(&from, temp.path(), &files).unwrap();
    assert!(!first.reused);
    {
        let accounts = from.accounts.borrow();
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0], accounts[1]);
    }
    let repeated = beat_upload::upload(&from, temp.path(), &files).unwrap();
    assert!(repeated.reused);
    assert_eq!(first.id, repeated.id);
    let counts: serde_json::Value = tauri::async_runtime::block_on(async {
        let counts = client.get(format!("{origin}/fixture/counts")).send().await;
        counts.unwrap().json().await.unwrap()
    });
    assert_eq!(
        counts,
        json!({"beats": 1, "publications": 0, "files": 1, "puts": 1})
    );
}
