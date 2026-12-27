use super::*;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};
use tempfile::TempDir;

fn host() -> Result<(TempDir, Store)> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(&temp.path().join("isolated"))?;
    Ok((temp, store))
}

fn headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, "localhost:3210".parse().unwrap());
    headers.insert(header::ORIGIN, "http://localhost:3210".parse().unwrap());
    headers
}

fn code(store: &Store) -> Result<String> {
    Ok(fs::read_to_string(store.home().join("bootstrap.txt"))?
        .trim()
        .into())
}

fn register(bootstrap: &str) -> Value {
    json!({"action":"register","bootstrap":bootstrap,"name":"Admin","label":"Laptop"})
}

fn rejected(response: Outcome<Response>) -> String {
    response.err().expect("request must fail").code
}

#[test]
fn only_the_configured_origin_can_begin_or_resume_a_ceremony() -> Result<()> {
    let (_temp, store) = host()?;
    let identity = Identity::configured(&store, 3210, None)?;
    let mut local = headers();
    assert!(identity.trusted(&Method::POST, &local));
    local.remove(header::ORIGIN);
    assert!(identity.trusted(&Method::GET, &local));
    assert!(!identity.trusted(&Method::POST, &local));
    local.insert(header::ORIGIN, "http://localhost:3211".parse()?);
    assert!(!identity.trusted(&Method::GET, &local));
    assert_eq!(
        rejected(identity.handle(&store, &local, register(&code(&store)?))),
        "invalid_origin"
    );
    let mut wrong_host = headers();
    wrong_host.insert(header::HOST, "127.0.0.1:3210".parse()?);
    assert!(!identity.trusted(&Method::POST, &wrong_host));
    let mut duplicate = headers();
    duplicate.append(header::ORIGIN, "http://localhost:3210".parse()?);
    assert!(!identity.trusted(&Method::POST, &duplicate));
    duplicate = headers();
    duplicate.append(header::HOST, "localhost:3210".parse()?);
    assert!(!identity.trusted(&Method::POST, &duplicate));
    drop(identity);
    for url in [
        "https://127.0.0.1",
        "http://example.org",
        "https://example.org/console",
        "https://a@example.org",
        "https://example.org?u=a",
        "https://example.org/#console",
    ] {
        assert!(Identity::configured(&store, 3210, Some(url.into())).is_err());
    }
    let secure = Identity::configured(&store, 3210, Some("https://console.example.org/".into()))?;
    assert!(!secure.trusted(&Method::POST, &headers()));
    let mut remote = HeaderMap::new();
    remote.insert(header::HOST, "console.example.org".parse()?);
    remote.insert(header::ORIGIN, "https://console.example.org".parse()?);
    assert!(secure.trusted(&Method::POST, &remote));
    assert_eq!(
        secure
            .handle(&store, &remote, register(&code(&store)?))?
            .body["publicKey"]["rp"]["id"],
        "console.example.org"
    );
    Ok(())
}

#[test]
fn standard_ports_match_the_browser_serialized_origin() -> Result<()> {
    let (_temp, store) = host()?;
    let local = Identity::configured(&store, 80, None)?;
    assert_eq!(local.origin, "http://localhost");
    assert_eq!(local.authority, "localhost");
    drop(local);
    let secure = Identity::configured(
        &store,
        3210,
        Some("https://console.example.org:443/".into()),
    )?;
    assert_eq!(secure.origin, "https://console.example.org");
    assert_eq!(secure.authority, "console.example.org");
    Ok(())
}

#[test]
fn bootstrap_is_private_rotates_on_restart_and_only_removes_its_own_file() -> Result<()> {
    let (_temp, store) = host()?;
    let path = store.home().join("bootstrap.txt");
    let first = Identity::configured(&store, 3210, None)?;
    let old = code(&store)?;
    assert_eq!(old.len(), 64);
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
    // Recreate a service after unclean termination with a surviving marker.
    let second = Identity::configured(&store, 3210, None)?;
    let new = code(&store)?;
    assert_ne!(old, new);
    drop(first);
    assert_eq!(code(&store)?, new);
    assert_eq!(
        rejected(second.handle(&store, &headers(), register(&old))),
        "forbidden"
    );
    drop(second);
    assert!(!path.exists());
    let third = Identity::configured(&store, 3210, None)?;
    let text = format!("{}\n", "f".repeat(64));
    fs::write(&path, &text)?;
    drop(third);
    assert!(Identity::configured(&store, 3210, None).is_err());
    assert_eq!(fs::read_to_string(&path)?, text);
    let unrelated = store.home().join("unrelated");
    fs::rename(&path, &unrelated)?;
    symlink(&unrelated, &path)?;
    assert!(Identity::configured(&store, 3210, None).is_err());
    assert!(path.is_symlink());
    assert_eq!(fs::read_to_string(&unrelated)?, text);
    Ok(())
}

#[test]
fn bootstrapping_requires_a_fresh_independent_credential_and_user_verification() -> Result<()> {
    let (_temp, store) = host()?;
    let identity = Identity::configured(&store, 3210, None)?;
    let mut headers = headers();
    for token in [
        crate::local::token(),
        format!("device.{}.{}", "a".repeat(32), crate::local::token()),
    ] {
        headers.insert(header::AUTHORIZATION, format!("Bearer {token}").parse()?);
        assert!(identity.authenticate(&Method::POST, &headers).is_none());
        let public = identity.handle(&store, &headers, json!({"action":"status"}))?;
        assert_eq!(
            public.body,
            json!({
                "origin":"http://localhost:3210","registered":false,"authenticated":false
            })
        );
        assert_eq!(
            rejected(identity.handle(&store, &headers, register(&token))),
            "forbidden"
        );
        for denied in [
            json!({"action":"login"}),
            json!({"action":"reauthenticate"}),
            json!({"action":"logout"}),
            json!({"action":"add","label":"second"}),
            json!({"action":"revoke","id":Uuid::new_v4()}),
        ] {
            assert_eq!(
                rejected(identity.handle(&store, &headers, denied)),
                "unauthorized"
            );
        }
    }
    let bootstrap = code(&store)?;
    for label in [" ".into(), "a\nb".into(), "a".repeat(65)] {
        let mut invalid = register(&bootstrap);
        invalid["label"] = json!(label);
        assert_eq!(
            rejected(identity.handle(&store, &headers, invalid)),
            "invalid_request"
        );
    }
    let mut unknown = register(&bootstrap);
    unknown["role"] = json!("admin");
    assert_eq!(
        rejected(identity.handle(&store, &headers, unknown)),
        "invalid_request"
    );
    let begin = || identity.handle(&store, &headers, register(&bootstrap));
    let attempt = begin()?;
    assert_eq!(attempt.body["publicKey"]["rp"]["id"], "localhost");
    assert_eq!(
        attempt.body["publicKey"]["authenticatorSelection"]["userVerification"],
        "required"
    );
    assert!(attempt.body["publicKey"]["challenge"].is_string());
    assert!(!attempt.body.to_string().contains(&bootstrap));
    let retry = begin()?;
    assert_ne!(
        attempt.body["publicKey"]["challenge"],
        retry.body["publicKey"]["challenge"]
    );
    let finish = |attempt: &Response| {
        identity.handle(
            &store,
            &headers,
            json!({
                "action":"finish", "challenge_id":attempt.body["challenge_id"],
                "credential":{"message":"must not be audited"}
            }),
        )
    };
    assert_eq!(rejected(finish(&attempt)), "expired");
    assert_eq!(rejected(finish(&retry)), "verification_failed");
    assert_eq!(rejected(finish(&retry)), "expired");
    let audit = serde_json::to_string(&store.audit()?)?;
    assert!(audit.contains("identity.verify"));
    for secret in [
        &bootstrap,
        "must not be audited",
        retry.body["challenge_id"].as_str().unwrap(),
    ] {
        assert!(!audit.contains(secret));
    }
    let pending = begin()?;
    identity
        .state
        .lock()
        .unwrap()
        .bootstrap
        .as_mut()
        .unwrap()
        .life
        .end = now();
    assert_eq!(rejected(finish(&pending)), "expired");
    assert_eq!(rejected(begin()), "expired");
    assert!(store.get::<Value>("console.identity.v1")?.is_none());
    Ok(())
}

#[test]
fn corrupt_identity_never_reopens_registration() -> Result<()> {
    let (_temp, store) = host()?;
    store.set("console.identity.v1", &json!({"devices":[]}))?;
    assert!(Identity::configured(&store, 3210, None).is_err());
    assert!(!store.home().join("bootstrap.txt").exists());
    Ok(())
}
