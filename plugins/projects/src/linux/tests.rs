use super::{
    model::{self, Item, Kind},
    store::Store,
    *,
};
use agentdrome_plugin_sdk::{Effect, Visibility};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::symlink};
use tempfile::tempdir;

fn request(name: &str, input: Value, phase: Phase) -> Call {
    serde_json::from_value(
        json!({"capability":format!("projects.{name}"),"node":"test","local_node":"test",
        "app":"codex","instance":"default","phase":phase,"input":input}),
    )
    .unwrap()
}

fn save(ctx: &mut Context, input: Value) -> Result<Value> {
    let mut req = request("save", input, Phase::Preview);
    req.preview = Some(handle(ctx, &req)?);
    req.phase = Phase::Apply;
    handle(ctx, &req)
}

fn entry(id: &str) -> Item {
    Item {
        kind: Kind::Mcp,
        id: id.into(),
        enabled: Some(true),
        revision: 1,
    }
}

#[test]
fn declarations_are_local_and_never_resolve_credentials_or_launches() {
    let manifest = manifest::manifest();
    assert_eq!(manifest.capabilities.len(), 10);
    for cap in manifest.capabilities {
        assert_eq!(cap.visibility, Visibility::Local);
        assert_eq!(cap.input_schema["additionalProperties"], false);
        assert_ne!(cap.effect, Effect::Refresh);
    }
    assert_eq!(manifest.requires.len(), 11);
    assert!(manifest.requires.iter().all(|name| matches!(
        name.as_str(),
        "provider.get"
            | "provider.selection"
            | "instance.list"
            | "mcp.list"
            | "mcp.plan"
            | "mcp.sync"
            | "mcp.rollback"
            | "resources.list"
            | "resources.plan"
            | "resources.set"
            | "resources.rollback"
    )));
}

#[test]
fn only_precise_unambiguous_references() {
    for id in [
        "/path",
        "../label",
        "NAME",
        "sk-test",
        "github_pat_example",
        "not.an.id",
        "xoxb-123",
    ] {
        assert!(!entry(id).valid());
    }
    assert!(
        !Item {
            revision: 0,
            ..entry("test")
        }
        .valid()
    );
    assert!(
        !Item {
            enabled: None,
            ..entry("test")
        }
        .valid()
    );
    assert!(
        !Item {
            revision: model::MAX_REV + 1,
            ..entry("test")
        }
        .valid()
    );
    let ids = [
        Item {
            kind: Kind::Skill,
            ..entry("lint")
        },
        Item {
            kind: Kind::Prompt,
            ..entry("lint")
        },
    ];
    assert!(model::validate(&ids, true).is_err());
    let instance = Item {
        kind: Kind::Instance,
        id: uuid::Uuid::new_v4().to_string(),
        revision: 1,
        enabled: None,
    };
    assert!(model::validate(std::slice::from_ref(&instance), false).is_err());
    assert!(model::validate(&[instance], true).is_ok());
    assert!(model::validate(&[entry("one"), entry("one")], true).is_err());
    let excessive: Vec<_> = (0..=model::MAX_ITEMS)
        .map(|n| entry(&format!("item{n}")))
        .collect();
    assert!(model::validate(&excessive, true).is_err());
}

#[test]
fn preview_does_not_initialize_data_and_apply_rechecks_directory_identity() -> Result<()> {
    let root = tempdir()?;
    let workspace = root.path().join("work");
    fs::create_dir(&workspace)?;
    let data = tempdir()?;
    let mut ctx = Context::for_test(data.path());
    let edit = json!({"workspace":workspace,"if_global_revision":0,"if_revision":0,"items":[entry("docs")]});
    let mut req = request("save", edit.clone(), Phase::Preview);
    req.preview = Some(handle(&mut ctx, &req)?);
    assert_eq!(fs::read_dir(data.path())?.count(), 0);
    fs::rename(&workspace, root.path().join("old"))?;
    fs::create_dir(&workspace)?;
    req.phase = Phase::Apply;
    assert!(handle(&mut ctx, &req).is_err());
    assert_eq!(fs::read_dir(data.path())?.count(), 0);
    let alias = root.path().join("alias");
    symlink(&workspace, &alias)?;
    let mut stale = edit.clone();
    stale["workspace"] = json!(alias);
    assert!(save(&mut ctx, stale).is_err());
    save(&mut ctx, edit)?;
    assert_eq!(fs::read_dir(workspace)?.count(), 0);
    assert!(Store::read(&ctx, "codex", "different").is_err());
    Ok(())
}

#[test]
fn disabled_inheritance_survives_edit_and_unrelated_global_changes() -> Result<()> {
    let data = tempdir()?;
    let work = tempdir()?;
    let mut ctx = Context::for_test(data.path());
    let global = save(&mut ctx, json!({"if_revision":0,"items":[entry("global")]}))?;
    let mut req = json!({"workspace":work.path(),"if_global_revision":global["revision"],"if_revision":0,
        "inherit":false,"items":[entry("docs")]});
    let saved = save(&mut ctx, req.clone())?;
    req.as_object_mut().unwrap().remove("inherit");
    req["if_revision"] = saved["revision"].clone();
    save(&mut ctx, req.clone())?;
    assert!(save(&mut ctx, req).is_err());
    save(
        &mut ctx,
        json!({"if_revision":global["revision"],"items":[entry("other")]}),
    )?;
    let selection = Store::read(&ctx, "codex", "test")?.select(Some(work.path()))?;
    assert_eq!(selection.items, vec![("workspace", entry("docs"))]);
    Ok(())
}

#[test]
fn invalid_or_shared_storage_is_never_replaced() -> Result<()> {
    let root = tempdir()?;
    let mut ctx = Context::for_test(root.path());
    let file = root.path().join("projects-codex.json");
    let original = root.path().join("another");
    fs::write(&original, b"unaltered")?;
    symlink(&original, &file)?;
    let edit = json!({"if_revision":0,"items":[]});
    assert!(save(&mut ctx, edit.clone()).is_err());
    assert_eq!(fs::read(&original)?, b"unaltered");
    fs::remove_file(&file)?;
    save(&mut ctx, edit)?;
    let previous = fs::read(&file)?;
    fs::hard_link(&file, root.path().join("copy"))?;
    assert!(save(&mut ctx, json!({"if_revision":1,"items":[]})).is_err());
    assert_eq!(fs::read(&file)?, previous);
    Ok(())
}
