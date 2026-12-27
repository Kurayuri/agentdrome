use super::*;
use launch::Binary;
use workspace::Workspaces;

#[test]
fn passive_workspace_selection_is_owner_specific_and_has_no_side_effect() {
    let temp = TempDir::new().unwrap();
    let state = directory(temp.path(), "state");
    let one = Workspaces::new(&state, &owner(), None).unwrap();
    let two = Workspaces::new(&state, &owner(), None).unwrap();
    assert_eq!(one.list(), ["default"]);
    one.choose("default").unwrap();
    assert!(!state.join("workspaces").exists());
    assert!(one.existing("default").is_err());
    let first = one.materialize("default").unwrap();
    let second = two.materialize("default").unwrap();
    assert_ne!(first, second);
    assert!(two.open("default", &first).is_err());
    assert_eq!(one.existing("default").unwrap(), first.path);
    assert_eq!(
        first.path.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(one.materialize("uncatalogued").is_err());
}

#[test]
fn custom_roots_reject_aliases_replacements_and_writeable_projects() {
    let temp = TempDir::new().unwrap();
    let state = directory(temp.path(), "state");
    let root = directory(temp.path(), "projects");
    let folder = directory(&root, "测试");
    let owner = owner();
    let group = Workspaces::new(&state, &owner, Some(root.clone())).unwrap();
    for choice in [
        ".", "..", "a/b", "\\root", "/tmp", "other", "hidden\n", ".secret", "",
    ] {
        assert!(group.choose(choice).is_err());
    }
    symlink(&folder, root.join("alias")).unwrap();
    assert_eq!(group.list(), ["测试"]);
    let pinned = group.materialize("测试").unwrap();
    group.open("测试", &pinned).unwrap();
    fs::rename(&folder, root.join("moved")).unwrap();
    directory(&root, "测试");
    assert!(group.open("测试", &pinned).is_err());
    fs::set_permissions(&folder, Permissions::from_mode(0o777)).unwrap();
    assert!(group.choose("测试").is_err());
    for bad in [
        state.clone(),
        state.join("data"),
        temp.path().to_owned(),
        PathBuf::from("projects"),
    ] {
        assert!(Workspaces::new(&state, &owner, Some(bad)).is_err());
    }
}

#[test]
fn executable_substitution_and_embedded_startup_commands_are_rejected() {
    let temp = TempDir::new().unwrap();
    let home = directory(temp.path(), "home");
    let project = directory(temp.path(), "sample");
    let exe = home.join("codex");
    fs::write(&exe, "test").unwrap();
    fs::set_permissions(&exe, Permissions::from_mode(0o777)).unwrap();
    assert!(Binary::inspect(exe.clone()).is_err());
    fs::set_permissions(&exe, Permissions::from_mode(0o700)).unwrap();
    let launch = Launch {
        binary: Binary::inspect(exe.clone()).unwrap(),
        directory: fs::File::open(&project).unwrap(),
        home: home.clone(),
    };
    assert!(launch.command(Some("invalid model"), None).is_err());
    launch.command(Some("example"), None).unwrap();
    fs::write(&exe, "replacement").unwrap();
    assert!(launch.command(None, None).is_err());
    launch::check_config(&home, &project).unwrap();
    let config = directory(&project, ".codex").join("config.toml");
    fs::write(&config, "").unwrap();
    assert!(launch::check_config(&home, &project).is_err());
}

#[test]
fn explicit_fork_accepts_only_a_private_active_restored_rollout() {
    let temp = TempDir::new().unwrap();
    let thread = Uuid::new_v4();
    let root = temp.path().to_path_buf();
    let branch = root.join("a".repeat(64)).join("codex/sessions/2026/12/27");
    fs::create_dir_all(&branch).unwrap();
    let rollout = branch.join(format!("rollout-example-{thread}.jsonl"));
    fs::write(&rollout, "{}").unwrap();
    fs::set_permissions(&rollout, Permissions::from_mode(0o600)).unwrap();
    let pinned = || (rollout.as_path(), rollout_stamp(&rollout).unwrap());
    let before = pinned();
    let mut fork = resume::Fork::capture(thread, before, root.clone()).unwrap();
    fork.verify().unwrap();
    fork.thread = Uuid::new_v4();
    assert!(fork.verify().is_err());
    fork.thread = thread;
    fs::write(&rollout, "{\"replaced\":true}").unwrap();
    assert!(fork.verify().is_err());
    assert!(resume::Fork::capture(thread, before, root.clone()).is_err());
    let fork = resume::Fork::capture(thread, pinned(), root.clone()).unwrap();
    let replacement = branch.join("replacement");
    fs::write(&replacement, "{\"replaced\":true}").unwrap();
    fs::set_permissions(&replacement, Permissions::from_mode(0o600)).unwrap();
    fs::rename(&replacement, &rollout).unwrap();
    assert!(fork.verify().is_err());
    let fork = resume::Fork::capture(thread, pinned(), root).unwrap();
    fs::hard_link(&rollout, branch.join("alias")).unwrap();
    assert!(fork.verify().is_err());
}
