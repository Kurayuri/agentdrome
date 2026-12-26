use super::*;
use crate::{
    catalog::{Item, Record},
    deployment::{Plan, Rollback, Set},
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const NAME: &str = "review";
const DESCRIPTION: &str = "---\nname: review\ndescription: Review\n---\n";

struct Fixture {
    root: Root,
    data: TempDir,
    native: TempDir,
}

fn private(path: &Path) {
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn file(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o640)).unwrap();
}

impl Fixture {
    fn new(kind: Kind) -> Self {
        let data = tempfile::tempdir().unwrap();
        let native = tempfile::tempdir().unwrap();
        private(data.path());
        fs::set_permissions(native.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let root = Root::at(App::Codex, native.path().into()).unwrap();
        let fixture = Fixture { root, data, native };
        let mut catalog = fixture.catalog();
        let content = match kind {
            Kind::Skill => format!("{DESCRIPTION}Hello"),
            Kind::Prompt => "Hello".into(),
        };
        let current = Record {
            version: "1.0.0".into(),
            source: "editor".into(),
            revision: 1,
            sha256: sha(&content),
            content,
        };
        let mut state = catalog.state.clone();
        state.items.insert(
            NAME.into(),
            Item {
                current,
                kind,
                apps: BTreeMap::new(),
            },
        );
        state.serial += 1;
        catalog.persist(state).unwrap();
        fixture
    }

    fn catalog(&self) -> Catalog {
        Catalog::open(self.data.path(), "test-node", true).unwrap()
    }

    fn target(&self) -> PathBuf {
        let kind = self.catalog().state.item(NAME).unwrap().kind;
        self.native.path().join(self.root.relative(kind, NAME))
    }

    fn plan(&self, catalog: &Catalog, enabled: bool) -> Plan {
        let revision = catalog.state.item(NAME).unwrap().current.revision;
        Plan::set(
            catalog,
            &self.root,
            Set {
                id: NAME.into(),
                revision,
                enabled,
                expect: None,
            },
        )
        .unwrap()
    }

    fn interrupted(&self, enable: bool, stage: bool, commit: bool) -> Pending {
        let mut catalog = self.catalog();
        let plan = self.plan(&catalog, enable);
        let text = plan.output.as_deref();
        let (mut tx, kind, dir) = prepare(
            &mut catalog,
            &self.root,
            NAME,
            &plan.before,
            text,
            plan.next,
        )
        .unwrap();
        if stage || commit {
            tx.stage(&mut catalog, &dir, text).unwrap();
        }
        if commit {
            tx.write(&dir, kind).unwrap();
        }
        tx
    }

    fn recover(&self, keep: bool) -> Result<Value> {
        let mut call: Call = serde_json::from_value(
            json!({"app":"codex","capability":"resources.recover",
            "instance":"default","node":"test-node","local_node":"test-node","phase":"preview","input":{"keep_files":keep}}),
        )?;
        let mut catalog = self.catalog();
        call.preview = Some(recover(
            &mut catalog,
            Some(&self.root),
            &call,
            App::Codex,
            keep,
        )?);
        call.phase = Phase::Apply;
        recover(&mut catalog, Some(&self.root), &call, App::Codex, keep)
    }
}

#[test]
fn restart_before_publish_cancels_without_removing_existing_files() {
    for stage in [false, true] {
        let fixture = Fixture::new(Kind::Prompt);
        let target = fixture.target();
        file(&target, "Unrelated native paragraph\r\n");
        let before = target.metadata().unwrap().ino();
        let tx = fixture.interrupted(true, stage, false);
        let temp = target.with_file_name(tx.temp());
        assert_eq!(temp.exists(), stage);
        let result = fixture.recover(false).unwrap();
        assert_eq!(result["action"], "cancel");
        assert!(!temp.exists());
        assert_eq!(target.metadata().unwrap().ino(), before);
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "Unrelated native paragraph\r\n"
        );
        let catalog = fixture.catalog();
        assert!(catalog.state.pending.is_none());
        assert!(catalog.state.item(NAME).unwrap().apps.is_empty());
    }
}

#[test]
fn restart_after_exchange_finishes_once_and_retains_undo() {
    let fixture = Fixture::new(Kind::Prompt);
    let target = fixture.target();
    file(&target, "Unrelated native paragraph\r\n");
    let tx = fixture.interrupted(true, false, true);
    let temp = target.with_file_name(tx.temp());
    assert_eq!(
        fs::read_to_string(&temp).unwrap(),
        "Unrelated native paragraph\r\n"
    );
    let published = target.metadata().unwrap().ino();
    assert_eq!(fixture.recover(false).unwrap()["action"], "finish");
    assert!(!temp.exists());
    assert!(fixture.recover(false).is_err());
    assert_eq!(published, target.metadata().unwrap().ino());
    let mut catalog = fixture.catalog();
    let slot = &catalog.state.item(NAME).unwrap().apps[&App::Codex];
    let receipt = slot.undo.as_ref().unwrap().receipt.clone();
    let rollback = Plan::rollback(
        &catalog,
        &fixture.root,
        Rollback {
            id: NAME.into(),
            receipt,
        },
    )
    .unwrap();
    rollback.commit(&mut catalog, &fixture.root).unwrap();
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "Unrelated native paragraph\r\n"
    );
    assert!(catalog.state.item(NAME).unwrap().apps.is_empty());
}

#[test]
fn changed_original_or_temporary_is_only_abandoned_by_explicit_choice() {
    for edit_temp in [false, true] {
        let fixture = Fixture::new(Kind::Prompt);
        let target = fixture.target();
        file(&target, "Native");
        let tx = fixture.interrupted(true, false, true);
        let temp = target.with_file_name(tx.temp());
        let edited = if edit_temp { &temp } else { &target };
        file(edited, "Unconfirmed user change");
        assert!(fixture.recover(false).is_err());
        assert!(fixture.catalog().state.pending.is_some());
        assert_eq!(fixture.recover(true).unwrap()["action"], "keep_files");
        assert!(temp.exists() && target.exists());
        assert_eq!(
            fs::read_to_string(edited).unwrap(),
            "Unconfirmed user change"
        );
        assert!(fixture.catalog().state.item(NAME).unwrap().apps.is_empty());
    }
}

#[test]
fn recovery_rejects_replaced_files_even_when_digest_and_mode_match() {
    for published in [false, true] {
        let fixture = Fixture::new(Kind::Skill);
        let target = fixture.target();
        let tx = fixture.interrupted(true, !published, published);
        let path = if published {
            target
        } else {
            target.with_file_name(tx.temp())
        };
        let other = fixture.native.path().join("copy");
        fs::copy(&path, &other).unwrap();
        assert_ne!(
            path.metadata().unwrap().ino(),
            other.metadata().unwrap().ino()
        );
        fs::rename(other, &path).unwrap();
        assert!(fixture.recover(false).is_err());
        assert!(path.exists());
        assert_eq!(fixture.recover(true).unwrap()["action"], "keep_files");
        assert!(path.exists());
    }
}

#[test]
fn restart_around_skill_removal_only_cleans_a_plugin_created_leaf() {
    for existing in [false, true] {
        let fixture = Fixture::new(Kind::Skill);
        let target = fixture.target();
        let leaf = target.parent().unwrap();
        if existing {
            fs::create_dir_all(leaf).unwrap();
            private(leaf.parent().unwrap());
            private(leaf);
        }
        fixture.interrupted(true, true, false);
        assert_eq!(fixture.recover(false).unwrap()["action"], "cancel");
        assert_eq!(leaf.exists(), existing);
        fixture.interrupted(true, false, true);
        assert_eq!(fixture.recover(false).unwrap()["action"], "finish");
        assert!(target.exists());
        let tx = fixture.interrupted(false, false, true);
        assert!(target.with_file_name(tx.temp()).exists());
        assert_eq!(fixture.recover(false).unwrap()["action"], "finish");
        assert_eq!(leaf.exists(), existing);
        let mut catalog = fixture.catalog();
        let undo = catalog.state.item(NAME).unwrap().apps[&App::Codex]
            .undo
            .as_ref()
            .unwrap();
        let rollback = Plan::rollback(
            &catalog,
            &fixture.root,
            Rollback {
                id: NAME.into(),
                receipt: undo.receipt.clone(),
            },
        )
        .unwrap();
        rollback.commit(&mut catalog, &fixture.root).unwrap();
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            format!("{DESCRIPTION}Hello")
        );
    }
}

#[test]
fn stale_plans_cannot_adopt_a_replaced_or_new_directory() {
    let fixture = Fixture::new(Kind::Skill);
    let target = fixture.target();
    let mut catalog = fixture.catalog();
    let plan = fixture.plan(&catalog, true);
    let skills = fixture.native.path().join("skills");
    fs::create_dir(&skills).unwrap();
    private(&skills);
    assert!(plan.commit(&mut catalog, &fixture.root).is_err());
    let plan = fixture.plan(&catalog, true);
    fs::rename(&skills, skills.with_file_name("former")).unwrap();
    fs::create_dir(&skills).unwrap();
    private(&skills);
    assert!(plan.commit(&mut catalog, &fixture.root).is_err());
    assert!(catalog.state.pending.is_none());
    assert!(!target.exists());
    assert!(Catalog::open(fixture.data.path(), "test-node", true).is_err());
}

#[test]
fn publication_reserves_space_for_the_second_durable_stamp() {
    let fixture = Fixture::new(Kind::Prompt);
    let target = fixture.target();
    file(&target, "Native");
    let mut tx = fixture.interrupted(true, false, false);
    let mut catalog = fixture.catalog();
    let before = catalog.state.encode().unwrap().len();
    let reserved = tx.reserve();
    let dir = Dir::open(fixture.native.path(), false).unwrap();
    let output = format!(
        "Native{}",
        catalog.state.item(NAME).unwrap().current.block(NAME)
    );
    tx.stage(&mut catalog, &dir, Some(&output)).unwrap();
    let after = catalog.state.encode().unwrap().len();
    assert!(before < after && after <= before + reserved);
    assert_eq!(tx.reserve(), 0);
}

#[test]
fn concurrent_previews_share_the_catalog_but_cannot_alter_it() {
    let fixture = Fixture::new(Kind::Prompt);
    let mut first = Catalog::open(fixture.data.path(), "test-node", false).unwrap();
    let other = Catalog::open(fixture.data.path(), "test-node", false).unwrap();
    assert_eq!(
        fixture.plan(&first, true).report,
        fixture.plan(&other, true).report
    );
    assert!(first.persist(first.state.clone()).is_err());
    assert!(Catalog::open(fixture.data.path(), "test-node", true).is_err());
}

#[test]
fn replacement_of_the_catalog_directory_prevents_publication() {
    let fixture = Fixture::new(Kind::Prompt);
    let target = fixture.target();
    let mut catalog = fixture.catalog();
    let plan = fixture.plan(&catalog, true);
    fs::rename(fixture.data.path(), fixture.native.path().join("former")).unwrap();
    fs::create_dir(fixture.data.path()).unwrap();
    private(fixture.data.path());
    assert!(plan.commit(&mut catalog, &fixture.root).is_err());
    assert!(!target.exists());
    assert!(catalog.state.pending.is_none());
}

#[test]
fn metadata_only_release_and_rollback_keep_native_inode() {
    let fixture = Fixture::new(Kind::Skill);
    let target = fixture.target();
    let mut catalog = fixture.catalog();
    fixture
        .plan(&catalog, true)
        .commit(&mut catalog, &fixture.root)
        .unwrap();
    let inode = target.metadata().unwrap().ino();
    let mut state = catalog.state.clone();
    state.serial += 1;
    let current = &mut state.items.get_mut(NAME).unwrap().current;
    current.version = "2.0.0".into();
    current.revision = state.serial;
    catalog.persist(state).unwrap();
    let update = fixture
        .plan(&catalog, true)
        .commit(&mut catalog, &fixture.root)
        .unwrap();
    assert_eq!(update["deployed"]["version"], "2.0.0");
    let receipt = update["rollback"]["receipt"].as_str().unwrap().into();
    let rollback = Plan::rollback(
        &catalog,
        &fixture.root,
        Rollback {
            id: NAME.into(),
            receipt,
        },
    )
    .unwrap();
    let applied = rollback.commit(&mut catalog, &fixture.root).unwrap();
    assert_eq!(applied["deployed"]["version"], "1.0.0");
    assert_eq!(target.metadata().unwrap().ino(), inode);
}
