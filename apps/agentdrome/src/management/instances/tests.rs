// All fixtures run in private, disposable directories. No WebAuthn bypass,
// remote service, host login, default shell or model request is used.
use super::*;
use agentdrome_platform::launch::Project;
use std::{
    fs::{self, Permissions},
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
};
use tempfile::TempDir;

mod client;
mod contracts;
mod paths;

fn owner() -> Owner {
    Owner {
        issuer: Uuid::new_v4().to_string(),
        operator: Uuid::new_v4().to_string(),
    }
}

fn settings() -> Settings {
    Settings {
        app: APP.into(),
        name: "test-instance".into(),
        workspace: "sample".into(),
        account_id: Uuid::new_v4(),
        account_revision: 1,
        mode: Mode::Interactive,
        model: Some("sample-model".into()),
    }
}

fn directory(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, Permissions::from_mode(0o700)).unwrap();
    path
}

fn instance(project: &Path) -> Instance {
    Instance {
        id: Uuid::new_v4(),
        owner: owner(),
        settings: settings(),
        project: Project::inspect(project.to_owned()).unwrap(),
    }
}
