//! A recovery proof binds the pre-restore digest to the exact cold state
//! after sanitization. Neither digest alone authorizes a version rollback.
use super::{
    archive::{self, RECEIPT},
    cold_digest,
    envelope::{INVALID, Secret},
    files::{self, Slot},
    load_key, validate_paths,
};
use anyhow::{Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{hkdf, hmac};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    source: String,
    restored: String,
    mac: String,
}

impl Proof {
    fn message(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(&self.source, &self.restored))?)
    }
}

fn signing_key(secret: &Secret) -> Result<hmac::Key> {
    let prk =
        hkdf::Salt::new(hkdf::HKDF_SHA256, b"agentdrome recovery proof").extract(secret.as_ref());
    let okm = prk
        .expand(&[b"cold-state-v1"], hmac::HMAC_SHA256)
        .map_err(|_| anyhow!(INVALID))?;
    Ok(okm.into())
}

pub(super) fn write(root: &File, source: &str, secret: &Secret) -> Result<String> {
    let restored = archive::scan(root, None)?.cold_sha256;
    let mut proof = Proof {
        source: source.to_owned(),
        restored,
        mac: String::new(),
    };
    proof.mac = STANDARD.encode(hmac::sign(&signing_key(secret)?, &proof.message()?).as_ref());
    let mut file = files::create(root, Path::new(RECEIPT))?;
    file.write_all(&serde_json::to_vec(&proof)?)?;
    file.sync_all()?;
    root.sync_all()?;
    Ok(proof.restored)
}

/// Caller must already own the host lock, or hold the unpublished staging dir.
pub(crate) fn restored_from(home: &Path, expected_sha256: &str, key_file: &Path) -> Result<bool> {
    let home = files::absolute(home)?;
    let key = Slot::new(key_file)?;
    validate_paths(&home, &[&key.path])?;
    let receipt = Slot::new(&home.join(RECEIPT))?;
    let (file, stamp) = match receipt.reader() {
        Ok(v) => v,
        Err(e) if e.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOENT) => {
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    ensure!(stamp.size <= 1024, INVALID);
    let mut raw = Vec::new();
    file.take(1025).read_to_end(&mut raw)?;
    let proof: Proof = serde_json::from_slice(&raw).map_err(|_| anyhow!(INVALID))?;
    let (secret, key_stamp) = load_key(&key)?;
    let mac = STANDARD.decode(&proof.mac).map_err(|_| anyhow!(INVALID))?;
    let valid = proof.source == expected_sha256
        && hmac::verify(&signing_key(&secret)?, &proof.message()?, &mac).is_ok()
        && proof.restored == cold_digest(&home)?;
    key.unchanged(key_stamp)?;
    receipt.unchanged(stamp)?;
    Ok(valid)
}
