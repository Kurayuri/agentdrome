//! The login itself stays with the native agent. Only user-provided API keys
//! are sealed. The vault key is never shared with other plugins over RPC.
use anyhow::{Result, anyhow, ensure};
use ring::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use std::path::Path;
use zeroize::Zeroizing;

#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
mod macos;
#[cfg(windows)]
mod windows;

fn random(bytes: &mut [u8]) -> Result<()> {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| anyhow!("OS randomness unavailable"))
}

pub struct Vault(LessSafeKey);

impl Vault {
    pub fn load(root: &Path, create: bool) -> Result<Self> {
        let external = std::env::var_os("AGENTDROME_VAULT_KEY_FILE").map(std::path::PathBuf::from);
        Self::from_file(root, external.as_deref(), create)
    }

    #[cfg(windows)]
    fn from_file(root: &Path, external: Option<&Path>, create: bool) -> Result<Self> {
        // No fallback to a portable key, including for upgrades and recovery.
        ensure!(
            external.is_none(),
            "external vault keys are unsupported on Windows"
        );
        windows::load(root, create)
    }

    #[cfg(target_os = "macos")]
    fn from_file(root: &Path, external: Option<&Path>, create: bool) -> Result<Self> {
        ensure!(
            external.is_none(),
            "external vault keys are unsupported on macOS"
        );
        macos::load(root, create)
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn from_file(root: &Path, external: Option<&Path>, create: bool) -> Result<Self> {
        use anyhow::Context;
        use std::{fs, io::Write};
        use tempfile::NamedTempFile;

        let path = external
            .map(Path::to_owned)
            .unwrap_or_else(|| root.join("vault.key"));
        ensure!(path.is_absolute(), "vault key path must be absolute");
        if external.is_none() && create && !path.try_exists()? {
            let mut bytes = Zeroizing::new([0u8; 32]);
            random(bytes.as_mut())?;
            let mut tmp = NamedTempFile::new_in(root)?;
            tmp.write_all(bytes.as_ref())?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(&path)?;
            #[cfg(unix)]
            fs::File::open(root)?.sync_all()?;
        }
        let metadata =
            fs::symlink_metadata(&path).context("vault key missing, restore its backup")?;
        ensure!(
            metadata.is_file() && metadata.len() == 32,
            "invalid vault key file"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                metadata.permissions().mode() & 0o077 == 0,
                "vault key must be private"
            );
        }
        let bytes = Zeroizing::new(fs::read(path)?);
        Self::from_key(&bytes)
    }

    fn from_key(bytes: &[u8]) -> Result<Self> {
        let key = UnboundKey::new(&AES_256_GCM, bytes).map_err(|_| anyhow!("invalid vault key"))?;
        Ok(Self(LessSafeKey::new(key)))
    }

    pub fn seal(&self, id: &str, value: &str) -> Result<Vec<u8>> {
        let mut nonce = [0; 12];
        random(&mut nonce)?;
        let mut data = value.as_bytes().to_vec();
        self.0
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(id.as_bytes()),
                &mut data,
            )
            .map_err(|_| anyhow!("vault write failed"))?;
        let mut blob = nonce.to_vec();
        blob.extend(data);
        Ok(blob)
    }
    pub fn open(&self, id: &str, blob: &[u8]) -> Result<Zeroizing<String>> {
        ensure!(blob.len() >= 28, "invalid vault record");
        let mut data = Zeroizing::new(blob[12..].to_vec());
        let nonce = Nonce::try_assume_unique_for_key(&blob[..12])
            .map_err(|_| anyhow!("invalid vault nonce"))?;
        let plain = self
            .0
            .open_in_place(nonce, Aad::from(id.as_bytes()), &mut data)
            .map_err(|_| anyhow!("vault authentication failed"))?;
        Ok(Zeroizing::new(std::str::from_utf8(plain)?.to_owned()))
    }
}
#[cfg(test)]
pub(super) fn fixture() -> std::io::Result<tempfile::TempDir> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
    }
    #[cfg(not(unix))]
    tempfile::tempdir()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secrets_are_bound_to_their_account() -> Result<()> {
        let dir = fixture()?;
        let vault = Vault::from_file(dir.path(), None, true)?;
        let sealed = vault.seal("a", "example")?;
        assert!(!sealed.windows(7).any(|s| s == b"example"));
        assert_eq!(vault.open("a", &sealed)?.as_str(), "example");
        assert!(vault.open("b", &sealed).is_err());
        assert_ne!(vault.seal("a", "example")?, sealed);
        let absent = dir.path().join("missing");
        assert!(Vault::from_file(dir.path(), Some(&absent), true).is_err());
        assert!(!absent.exists());
        Ok(())
    }
}
