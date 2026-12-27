use super::*;
use crate::package::PackagePageAccess::{Read, ReadWrite};
use crate::{Core, package::PackagePageTarget};
use std::sync::atomic::{AtomicUsize, Ordering};

const HTML: &str =
    "<main><section data-query=\"demo.read\"><output data-field=\"value\"/></section></main>";

fn candidate() -> PackageChange {
    let manifest = Manifest::new("demo", "Demo", "")
        .version("1.0.0")
        .capability(Capability::new("demo.read", "Read", Effect::Read))
        .capability(Capability::new("demo.other", "Other", Effect::Read))
        .capability(
            Capability::new("demo.local", "Local", Effect::Read).visibility(Visibility::Local),
        )
        .capability(Capability::new("demo.form", "Form", Effect::Read))
        .capability(Capability::new("demo.save", "Save", Effect::Write));
    let response = json!({"jsonrpc":"2.0","id":1,"result":manifest});
    let code = format!(
        r#"#!/bin/sh
set -eu
read -r frame
case "$frame" in
    *'"phase":"query"'*) result='{{"value":7}}';;
    *'"phase":"preview"'*) if [ -f "$AGENTDROME_HOME/drift" ]; then result='2'; else result='1'; fi;;
    *'"phase":"apply"'*) printf 'applied\n' >> "$AGENTDROME_HOME/writes"; result='true';;
    *) printf '%s\n' '{response}'; exit 0;;
esac
printf 'invoked\n' >> "$AGENTDROME_HOME/calls"
printf '{{"jsonrpc":"2.0","id":1,"result":%s}}\n' "$result"
"#
    );
    let mut files = BTreeMap::from([
        ("bin/demo".to_owned(), code.into_bytes()),
        ("ui/main.html".to_owned(), HTML.as_bytes().to_vec()),
    ]);
    let resources = files
        .iter()
        .map(|(file, data)| json!({"path":file,"sha256":hex::encode(Sha256::digest(data))}))
        .collect::<Vec<_>>();
    let package = json!({
        "format":1,"id":"demo-package","minimum_host":"0.2.1","version":"1.0.0",
        "components":[{"runtime":"process_v1","entry":"bin/demo","manifest":manifest}],
        "navigation":[
            {"plugin":"demo","title":"Read","capability":"demo.read","page":"ui/main.html","queries":["demo.read"]},
            {"plugin":"demo","title":"Local","capability":"demo.local"},
            {"plugin":"demo","title":"Form","capability":"demo.form"},
            {"plugin":"demo","title":"Save","capability":"demo.save","page":"ui/main.html","queries":["demo.read"]}
        ],"resources":resources
    });
    files.insert(
        "manifest.json".to_owned(),
        serde_json::to_vec(&package).unwrap(),
    );
    PackageChange::Install(Arc::new(PackageCandidate::from_files(files).unwrap()))
}

async fn fixture() -> (TempDir, Arc<Core>) {
    let (dir, store, mut registry) = setup().await;
    let node = store.identity(None, Some("pages")).unwrap();
    apply(&mut registry, &store, candidate()).await;
    enable(&mut registry, &store, "demo", true);
    (
        dir,
        Core::assemble(store, node, registry, Grants::default()),
    )
}

async fn target(core: &Arc<Core>, name: &str) -> PackagePageTarget {
    let pages = core.package_pages(ReadWrite).await.unwrap();
    let entries = pages["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3, "{pages}");
    let row = entries
        .iter()
        .find(|row| row["capability"] == name)
        .unwrap();
    PackagePageTarget {
        plugin: "demo".into(),
        capability: name.into(),
        app: String::new(),
        instance: "default".into(),
        generation: row["generation"].as_str().unwrap().into(),
    }
}

#[tokio::test]
async fn pages_only_open_declared_resources_and_public_queries_of_this_target() -> Outcome<()> {
    let (_dir, core) = fixture().await;
    let home = core.store.home();
    let read = target(&core, "demo.read").await;
    assert_eq!(core.package_page(&read, Read).await?["html"], HTML);
    let form = target(&core, "demo.form").await;
    assert!(core.package_page(&form, Read).await.is_err());
    for wrong in [
        "demo.other",
        "demo.save",
        "demo.local",
        "demo.form",
        "another.read",
    ] {
        assert!(
            core.package_page_read(&read, wrong, json!({}), Read, || Ok(()))
                .await
                .is_err()
        );
    }
    for bad in [
        PackagePageTarget {
            app: "unlisted".into(),
            ..read.clone()
        },
        PackagePageTarget {
            instance: "second".into(),
            ..read.clone()
        },
        PackagePageTarget {
            generation: form.generation.clone(),
            ..read.clone()
        },
        PackagePageTarget {
            plugin: "another".into(),
            ..read.clone()
        },
    ] {
        assert!(core.package_page(&bad, Read).await.is_err());
        assert!(
            core.package_page_read(&bad, "demo.read", json!({}), Read, || Ok(()))
                .await
                .is_err()
        );
    }
    assert!(core.package_page_preview(&read, json!({})).await.is_err());
    assert!(!home.join("calls").exists());
    let result = core
        .package_page_read(&form, "demo.form", json!({}), Read, || Ok(()))
        .await?;
    assert_eq!(result["value"], 7);
    let count = AtomicUsize::new(0);
    let blocked = core
        .package_page_read(&read, "demo.read", json!({}), Read, || {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(())
            } else {
                Err(Fault::new("forbidden", "Revoked"))
            }
        })
        .await;
    assert_eq!(blocked.unwrap_err().code, "forbidden");
    let hash = core.registry.read().await.config.packages["demo-package"]
        .active
        .sha256
        .clone();
    let file = home.join("packages").join(hash).join("ui/main.html");
    fs::write(file, b"<p>changed</p>").unwrap();
    assert!(core.package_page(&read, Read).await.is_err());
    assert!(
        core.package_page_read(&read, "demo.read", json!({}), Read, || Ok(()))
            .await
            .is_err()
    );
    let directory = core.package_pages(ReadWrite).await?;
    assert_eq!(directory["entries"].as_array().unwrap().len(), 1);
    assert_eq!(directory["entries"][0]["capability"], "demo.form");
    Ok(())
}

#[tokio::test]
async fn page_writes_reproduce_preview_and_reauthorize_at_dispatch() -> Outcome<()> {
    let (_dir, core) = fixture().await;
    let home = core.store.home();
    let save = target(&core, "demo.save").await;
    let directory = core.package_pages(Read).await?;
    assert_eq!(directory["entries"].as_array().unwrap().len(), 2);
    assert!(core.package_page(&save, Read).await.is_err());
    assert!(
        core.package_page_read(&save, "demo.read", json!({}), Read, || Ok(()))
            .await
            .is_err()
    );
    assert_eq!(core.package_page(&save, ReadWrite).await?["html"], HTML);
    let preview = core.package_page_preview(&save, json!({})).await?;
    assert_eq!(preview["preview"], 1);
    fs::write(home.join("drift"), "drift").unwrap();
    assert!(
        core.package_page_apply(&save, json!({}), &preview, || Ok(()))
            .await
            .is_err()
    );
    fs::remove_file(home.join("drift")).unwrap();
    let checks = AtomicUsize::new(0);
    assert!(
        core.package_page_apply(&save, json!({}), &preview, || {
            if checks.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(())
            } else {
                Err(Fault::new("forbidden", "Revoked"))
            }
        })
        .await
        .is_err()
    );
    assert!(!home.join("writes").exists());
    core.package_page_apply(&save, json!({}), &preview, || Ok(()))
        .await?;
    {
        let mut registry = core.registry.write().await;
        enable(&mut registry, &core.store, "demo", false);
    }
    assert_eq!(core.package_pages(ReadWrite).await?["entries"], json!([]));
    assert!(
        core.package_page_apply(&save, json!({}), &preview, || Ok(()))
            .await
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(home.join("writes")).unwrap(),
        "applied\n"
    );
    Ok(())
}

#[tokio::test]
async fn default_page_target_requires_global_approval_and_a_public_package_capability() {
    use crate::WebChange;
    use agentdrome_contracts::{Binding, BindingScope as Scope};

    let (_dir, core) = fixture().await;
    let edit = |name: &str, scope, app: &str, instance: &str, remove| WebChange::Binding {
        target: Binding {
            capability: name.into(),
            plugin: "demo".into(),
            app: app.into(),
            instance: instance.into(),
        },
        scope,
        remove,
    };
    let plugin = &core.web_plugins().await["plugins"][0];
    for cap in plugin["capabilities"].as_array().unwrap() {
        assert_eq!(cap["default_bindable"], cap["visibility"] == "public");
    }
    for disallowed in [
        edit("demo.read", Scope::Target, "", "default", false),
        edit("demo.read", Scope::Application, "", "default", false),
        edit("demo.read", Scope::Global, "", "", false),
        edit("demo.read", Scope::Global, "", "other", false),
        edit("demo.read", Scope::Global, "alpha", "default", false),
        edit("demo.local", Scope::Global, "", "default", false),
    ] {
        assert!(core.web_change(disallowed, None, || Ok(())).await.is_err());
    }
    let change = |remove| edit("demo.read", Scope::Global, "", "default", remove);
    let plan = core
        .web_change(change(false), None, || Ok(()))
        .await
        .unwrap();
    assert_eq!(
        plan["bindings"],
        json!([{
            "capability":"demo.read", "plugin":"demo", "app":"", "instance":"default"
        }])
    );
    assert!(plan["impact"].is_object());
    assert_eq!(core.web_plugins().await["bindings"], json!([]));
    core.web_change(change(false), Some(&plan), || Ok(()))
        .await
        .unwrap();
    assert_eq!(core.web_plugins().await["bindings"], plan["bindings"]);
    assert!(
        core.web_change(change(false), Some(&plan), || Ok(()))
            .await
            .is_err()
    );
    let unbind = core
        .web_change(change(true), None, || Ok(()))
        .await
        .unwrap();
    core.web_change(change(true), Some(&unbind), || Ok(()))
        .await
        .unwrap();
    assert_eq!(core.web_plugins().await["bindings"], json!([]));
}
