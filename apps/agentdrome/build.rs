//! Embed only the release table supplied by the native build. Never discover
//! or execute programs from a Cargo target directory in the build script.
use std::{collections::HashSet, env, fs, io, path::PathBuf};

fn bundled(os: &str) -> Vec<&'static str> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for line in include_str!("bundled.txt").lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (id, targets) = line.split_once(' ').expect("invalid bundled.txt row");
        assert!(
            !id.is_empty()
                && id
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                && seen.insert(id),
            "invalid or duplicate bundled program {id}"
        );
        assert!(
            targets == "*"
                || targets
                    .split(',')
                    .all(|t| matches!(t, "linux" | "macos" | "windows")),
            "invalid targets for {id}"
        );
        if targets == "*" || targets.split(',').any(|t| t == os) {
            ids.push(id);
        }
    }
    ids
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=bundled.txt");
    println!("cargo:rerun-if-env-changed=AGENTDROME_DISTRIBUTION");
    println!(
        "cargo:rustc-env=AGENTDROME_TARGET={}",
        env::var("TARGET").unwrap()
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let ids = bundled(&env::var("CARGO_CFG_TARGET_OS").unwrap());
    fs::write(
        out.join("bundled.rs"),
        format!("const BUNDLED: &[&str] = &{ids:?};\n"),
    )?;
    let bytes = match env::var_os("AGENTDROME_DISTRIBUTION") {
        Some(value) => {
            let path = PathBuf::from(value);
            assert!(
                path.is_absolute()
                    && !path.to_string_lossy().contains(['\r', '\n'])
                    && path.symlink_metadata()?.is_file(),
                "AGENTDROME_DISTRIBUTION requires an absolute path to a regular file"
            );
            println!("cargo:rerun-if-changed={}", path.display());
            let bytes = fs::read(path)?;
            assert!(!bytes.is_empty(), "empty distribution table");
            bytes
        }
        // Linking diagnostics, cross checks and unit tests requires no native
        // executables. An unbound build has no program evidence to publish.
        None => Vec::new(),
    };
    fs::write(out.join("distribution.json"), bytes)
}
