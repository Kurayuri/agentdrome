use super::*;
use envelope::{CHUNK, Reader};
use std::{
    fs::{File, Permissions},
    io::Write,
    os::unix::fs::PermissionsExt,
};
use tempfile::{TempDir, tempdir};

fn simple() -> Result<(TempDir, File)> {
    let parent = tempdir()?;
    fs::set_permissions(parent.path(), Permissions::from_mode(0o700))?;
    let root = files::directory(parent.path())?;
    // Opaque synthetic contents for the stream tests. The CLI drill uses
    // real, independently initialized hosts and WAL databases.
    for name in ["host.sqlite3", "tls-identity.json"] {
        files::create(&root, Path::new(name))?.write_all(b"synthetic")?;
    }
    Ok((parent, root))
}

#[test]
fn complete_ordered_authenticated_stream() -> Result<()> {
    let (_temp, root) = simple()?;
    let data = vec![42; CHUNK + 7];
    files::create(&root, Path::new("data"))?.write_all(&data)?;
    let key = envelope::generate()?;
    let mut encrypted = Vec::new();
    let summary = archive::scan(&root, Some(Writer::new(&mut encrypted, &key)?))?;
    assert_eq!(
        archive::unpack(&mut encrypted.as_slice(), &key, None)?,
        summary
    );
    let mut other = Vec::new();
    archive::scan(&root, Some(Writer::new(&mut other, &key)?))?;
    assert_ne!(encrypted, other);
    assert!(archive::unpack(&mut encrypted.as_slice(), &envelope::generate()?, None).is_err());
    for offset in [0, 8, 40, 44, encrypted.len() - 1] {
        let mut damaged = encrypted.clone();
        damaged[offset] ^= 1;
        assert!(archive::unpack(&mut damaged.as_slice(), &key, None).is_err());
        assert!(archive::unpack(&mut &encrypted[..offset], &key, None).is_err());
    }
    encrypted.push(0);
    assert!(archive::unpack(&mut encrypted.as_slice(), &key, None).is_err());
    Ok(())
}

#[test]
fn refuses_mistyped_and_reordered_records() -> Result<()> {
    let key = envelope::generate()?;
    let mut encoded = Vec::new();
    let mut writer = Writer::new(&mut encoded, &key)?;
    writer.record(1, &mut [5])?;
    writer.record(1, &mut [6])?;
    let mut slice = encoded.as_slice();
    assert!(Reader::new(&mut slice, &key)?.record(2).is_err());
    let mut input = encoded.as_slice();
    let mut reader = Reader::new(&mut input, &key)?;
    assert_eq!(reader.record(1)?, [5]);
    let record_len = input.len();
    let start = encoded.len() - 2 * record_len;
    encoded[start..].rotate_right(record_len);
    assert!(
        Reader::new(&mut encoded.as_slice(), &key)?
            .record(1)
            .is_err()
    );
    Ok(())
}

#[test]
fn authenticated_metadata_still_cannot_escape_or_replace() -> Result<()> {
    let key = envelope::generate()?;
    let (temp, _root) = simple()?;
    let dest = Slot::new(&temp.path().join("recovered"))?;
    for name in [
        "",
        "/etc",
        "../escape",
        "missing/child",
        "a//b",
        "a/.",
        "a\\b",
        "host.lock",
        "endpoint.json",
        archive::RECEIPT,
    ] {
        let mut encoded = Vec::new();
        let mut writer = Writer::new(&mut encoded, &key)?;
        let mut invalid = serde_json::to_vec(&json!({
            "record":"entry","dir":false,"mode":384,"size":0,"path":name
        }))?;
        writer.record(1, &mut invalid)?;
        // Distinguish validation failure from reaching the end of the input.
        writer.record(1, &mut [0; 10])?;
        let mut input = encoded.as_slice();
        assert!(
            dest.with_stage(|_, stage| archive::unpack(&mut input, &key, Some(stage)))
                .is_err()
        );
        assert!(!dest.path.exists());
        assert!(!input.is_empty());
    }
    let mut encoded = Vec::new();
    let mut writer = Writer::new(&mut encoded, &key)?;
    for _ in 0..2 {
        let mut duplicate =
            br#"{"record":"entry","dir":false,"mode":384,"size":0,"path":"same"}"#.to_vec();
        writer.record(1, &mut duplicate)?;
    }
    writer.record(1, &mut [0; 10])?;
    let mut input = encoded.as_slice();
    assert!(archive::unpack(&mut input, &key, None).is_err());
    assert!(!input.is_empty());
    Ok(())
}

#[test]
fn rejected_stage_restores_write_access_only_on_its_own_directories() -> Result<()> {
    let (temp, _) = simple()?;
    let dest = Slot::new(&temp.path().join("recovered"))?;
    let result: Result<()> = dest.with_stage(|path, stage| {
        stage.mkdir(Path::new("nested"), 0o500)?;
        stage.finish()?;
        fs::rename(path.join("nested"), path.join("moved"))?;
        fs::create_dir(path.join("nested"))?;
        fs::set_permissions(path.join("nested"), Permissions::from_mode(0o500))?;
        anyhow::bail!("validation failed");
    });
    assert!(result.unwrap_err().to_string().contains("无法安全清理"));
    assert!(!dest.path.exists());
    let stage = fs::read_dir(temp.path())?
        .filter_map(Result::ok)
        .find(|d| {
            d.file_name()
                .to_string_lossy()
                .starts_with(".agentdrome-recovery-")
        })
        .context("missing isolated stage")?
        .path();
    for name in ["nested", "moved"] {
        assert_eq!(
            stage.join(name).metadata()?.permissions().mode() & 0o777,
            0o500
        );
    }
    Ok(())
}

struct ConcurrentWrite {
    path: PathBuf,
    writes: u32,
}

impl Write for ConcurrentWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.writes += 1;
        if self.writes == 3 {
            fs::write(&self.path, "concurrent update")?;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn rejects_source_changes_and_output_collisions() -> Result<()> {
    let (temp, root) = simple()?;
    let key = envelope::generate()?;
    for name in ["host.sqlite3", "late-file"] {
        let mut changed = ConcurrentWrite {
            path: temp.path().join(name),
            writes: 0,
        };
        assert!(archive::scan(&root, Some(Writer::new(&mut changed, &key)?)).is_err());
    }
    let dest = Slot::new(&temp.path().join("final"))?;
    dest.vacant()?;
    let staged = dest.temp()?;
    fs::write(&dest.path, "keep me")?;
    assert!(dest.publish(staged.path(), staged.as_file()).is_err());
    assert_eq!(fs::read(&dest.path)?, b"keep me");
    Ok(())
}

#[test]
fn rollout_proof_binds_secret_and_both_cold_states() -> Result<()> {
    let (temp, root) = simple()?;
    let home = temp.path();
    let store = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()?;
    let key_file = store.path().join("key");
    let key = envelope::generate()?;
    let slot = Slot::new(&key_file)?;
    let mut temp_key = slot.temp()?;
    temp_key.write_all(key.as_ref())?;
    slot.publish(temp_key.path(), temp_key.as_file())?;
    let original = cold_digest(home)?;
    assert!(!restored_from(home, &original, &key_file)?);
    fs::write(home.join("host.sqlite3"), "sanitized database")?;
    let after = proof::write(&root, &original, &key)?;
    assert_ne!(original, after);
    for name in ["rollouts.json", "host.lock", "endpoint.json"] {
        fs::write(home.join(name), "volatile")?;
    }
    assert!(restored_from(home, &original, &key_file)?);
    assert!(!restored_from(home, &after, &key_file)?);
    fs::write(&key_file, envelope::generate()?.as_ref() as &[u8])?;
    assert!(!restored_from(home, &original, &key_file)?);
    fs::write(&key_file, &key[..])?;
    fs::write(home.join("host.sqlite3"), "new version write")?;
    assert!(!restored_from(home, &original, &key_file)?);
    let receipt = home.join(archive::RECEIPT);
    let mut forged: Value = serde_json::from_slice(&fs::read(&receipt)?)?;
    forged["restored"] = json!(cold_digest(home)?);
    fs::write(receipt, serde_json::to_vec(&forged)?)?;
    assert!(!restored_from(home, &original, &key_file)?);
    Ok(())
}
