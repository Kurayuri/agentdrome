//! Static Cordis declarations are enough. There is no runtime tree in this
//! isolated test. None of the previews is allowed to start an ESM module.
use super::*;
use crate::{Core, PackageChange, Store, package::PackageCandidate};
use sha2::{Digest, Sha256};
use std::sync::Arc;

fn release(version: u8, expand: bool) -> PackageChange {
    let version = format!("{version}.0.0");
    let mut m = provider("brief", "show")
        .requires("guard.read")
        .version(&version)
        .app("app");
    if expand {
        m = m.permission("files.read");
    }
    let entry = format!("export function apply(){{throw Error('{version}')}}").into_bytes();
    let digest = hex::encode(Sha256::digest(&entry));
    let manifest = json!({"format":1,"id":"tools","version":version,"minimum_host":"0.2.1",
        "components":[{"runtime":"cordis","entry":"brief.mjs","manifest":m}],
        "resources":[{"path":"brief.mjs","sha256":digest}]});
    let files = BTreeMap::from([
        ("brief.mjs".into(), entry),
        (
            "manifest.json".into(),
            serde_json::to_vec(&manifest).unwrap(),
        ),
    ]);
    PackageChange::Install(Arc::new(PackageCandidate::from_files(files).unwrap()))
}

#[tokio::test]
async fn package_preview_reports_new_permissions_and_rejects_an_edited_guard_before_staging() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("host")).unwrap();
    let node = store.identity(None, Some(NODE)).unwrap();
    let core = Core::open(store, node, vec![], Grants::default())
        .await
        .unwrap();
    let original = release(1, false);
    let first = core.preview_package(original.clone()).await.unwrap();
    assert_eq!(first["impact"]["changes"], json!([]));
    assert!(!core.store().home().join("packages").exists());
    core.apply_package(original, &first, || Ok(()))
        .await
        .unwrap();

    let enable = || WebChange::Enabled {
        id: "brief".into(),
        enabled: true,
    };
    let review = core.web_change(enable(), None, || Ok(())).await.unwrap();
    assert_eq!(review["impact"]["summary"]["resume"], 1);
    core.web_change(enable(), Some(&review), || Ok(()))
        .await
        .unwrap();

    let change = release(2, true);
    let review = core.preview_package(change.clone()).await.unwrap();
    assert_eq!(
        review["registry_digest"],
        review["impact"]["registry_digest"]
    );
    assert_eq!(row(&review["impact"], "show")["kind"], "pause");
    assert_eq!(row(&review["impact"], "show")["reason"], "disabled");
    let same_rights = core.preview_package(release(2, false)).await.unwrap();
    assert_eq!(
        row(&same_rights["impact"], "show")["reason"],
        "program_changed"
    );
    let mut forged = review.clone();
    forged["impact"]["changes"] = json!([]);
    assert!(
        core.apply_package(change, &forged, || Ok(()))
            .await
            .is_err()
    );
    assert_eq!(
        core.packages().await["packages"][0]["active"]["manifest"]["version"],
        "1.0.0"
    );
    let path = core
        .store()
        .home()
        .join("packages")
        .join(review["sha256"].as_str().unwrap());
    assert!(!path.exists());
    assert!(!core.store().home().join("cordis").exists());
}

#[tokio::test]
async fn an_optional_approval_invalidates_stale_guards_without_pausing_the_handler() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open(&temp.path().join("host")).unwrap();
    let node = store.identity(None, Some(NODE)).unwrap();
    let provider = Manifest::new("gate", "Gate", "")
        .capability(read("guard.read").visibility(Visibility::Private));
    let executable = temp.path().join("gate");
    crate::process::fixture::executable(
        &executable,
        "#!/bin/sh\n: > \"$AGENTDROME_HOME/executed\"\nexit 13\n",
    )
    .unwrap();
    let core = Core::open(
        store,
        node,
        vec![crate::Bundled::fixture(executable, provider)],
        Grants::default(),
    )
    .await
    .unwrap();
    let version = release(1, false);
    let install = core.preview_package(version.clone()).await.unwrap();
    core.apply_package(version, &install, || Ok(()))
        .await
        .unwrap();
    let state = || WebChange::Enabled {
        id: "brief".into(),
        enabled: true,
    };
    let initial = core.web_change(state(), None, || Ok(())).await.unwrap();
    let next = release(2, false);
    let previous = core.preview_package(next.clone()).await.unwrap();
    let grant = |allow| WebChange::Dependency {
        id: "brief".into(),
        capability: "guard.read".into(),
        allow,
    };
    let review = core.web_change(grant(true), None, || Ok(())).await.unwrap();
    assert_eq!(review["impact"]["summary"]["authorization"], 1);
    assert_eq!(review["impact"]["changes"], json!([]));
    core.web_change(grant(true), Some(&review), || Ok(()))
        .await
        .unwrap();
    assert!(
        core.web_change(state(), Some(&initial), || Ok(()))
            .await
            .is_err()
    );
    assert!(
        core.apply_package(next.clone(), &previous, || Ok(()))
            .await
            .is_err()
    );
    let reviewed = core.preview_package(next).await.unwrap();
    assert_eq!(
        reviewed["impact"]["grants"][0]["removed"],
        json!(["guard.read"])
    );
    let lease = core.registry.read().await.lease("brief");
    let revoke = core
        .web_change(grant(false), None, || Ok(()))
        .await
        .unwrap();
    lease.check().unwrap();
    core.web_change(grant(false), Some(&revoke), || Ok(()))
        .await
        .unwrap();
    assert!(lease.check().is_err());
    assert!(!core.store().home().join("executed").exists());
    assert!(!core.store().home().join("cordis").exists());
}
