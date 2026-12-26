//! Windows only accepts a current-user DPAPI envelope in this registry's
//! vault.key. There is no external key, migration or raw key export path.
use super::{Vault, random};
use anyhow::{Context, Result, ensure};
use ring::digest::{SHA256, digest};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
    ptr, slice,
};
use tempfile::NamedTempFile;
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, GetFileInformationByHandle,
    },
};
use zeroize::{Zeroize, Zeroizing};

#[cfg(test)]
mod tests;

// The same versioned purpose is checked outside AND inside the sealed blob
// and supplied as public DPAPI optional entropy.
const PURPOSE: &[u8] = b"Agentdrome\0accounts.vault.key\0dpapi.current-user\0v1\0";
const KEY_LEN: usize = 32;
const MAX_FILE: usize = 16 * 1024;
const INVALID: &str = "invalid Windows account vault key";

// The Win32 input BLOB type predates const pointers. Both APIs borrow these
// bytes for the synchronous call only. All inputs are bounded by MAX_FILE.
fn input(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    }
}

// Only populated by successful DPAPI calls. Scrub the returned bytes
// on every return path, including when the recovered payload is malformed.
struct Output(CRYPT_INTEGER_BLOB);

impl Output {
    fn bytes(&self) -> Result<&[u8]> {
        let len = self.0.cbData as usize;
        ensure!(
            !self.0.pbData.is_null() && (1..=MAX_FILE).contains(&len),
            INVALID
        );
        // SAFETY: Successful DPAPI output owns cbData bytes until LocalFree.
        Ok(unsafe { slice::from_raw_parts(self.0.pbData, len) })
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if !self.0.pbData.is_null() {
            // SAFETY: Unique access to the DPAPI output. The same pointer
            // is returned exactly once to the allocator required by Win32.
            unsafe {
                slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize).zeroize();
                LocalFree(self.0.pbData.cast());
            }
        }
    }
}

fn provision(root: &Path, path: &Path) -> Result<()> {
    let protected = {
        let mut payload = Zeroizing::new([0u8; PURPOSE.len() + KEY_LEN]);
        payload[..PURPOSE.len()].copy_from_slice(PURPOSE);
        random(&mut payload[PURPOSE.len()..])?;
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: Input buffers live through the call. The only flag
        // suppresses UI, keeping protection scoped to the current user.
        let ok = unsafe {
            CryptProtectData(
                &input(payload.as_ref()),
                ptr::null(),
                &input(PURPOSE),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        ensure!(ok != 0, "Windows account vault protection failed");
        Output(out)
    };
    let data = protected.bytes()?;
    ensure!(
        PURPOSE.len() + data.len() + SHA256.output_len() <= MAX_FILE,
        INVALID
    );
    // The checksum detects file corruption and trailing bytes before DPAPI.
    // DPAPI authenticates the sealed contents and the application purpose.
    let mut tmp = NamedTempFile::new_in(root)?;
    tmp.write_all(PURPOSE)?;
    tmp.write_all(data)?;
    tmp.write_all(digest(&SHA256, data).as_ref())?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)
        .context("cannot create Windows account vault key")?;
    Ok(())
}

fn open(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

pub(super) fn load(root: &Path, create: bool) -> Result<Vault> {
    ensure!(root.is_absolute(), "vault key path must be absolute");
    let folder = fs::symlink_metadata(root)?;
    ensure!(
        folder.is_dir() && folder.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        INVALID
    );
    let path = root.join("vault.key");
    let mut file = match open(&path) {
        Err(e) if create && e.kind() == ErrorKind::NotFound => {
            provision(root, &path)?;
            open(&path)?
        }
        result => result.context("Windows account vault key unavailable")?,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The checked handle stays open through validation and reading.
    let valid = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    let metadata = file.metadata()?;
    ensure!(
        valid != 0
            && info.nNumberOfLinks == 1
            && metadata.is_file()
            && info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && metadata.len() > (PURPOSE.len() + SHA256.output_len()) as u64
            && metadata.len() <= MAX_FILE as u64,
        INVALID
    );
    let mut bytes = Zeroizing::new(vec![0; metadata.len() as usize]);
    file.read_exact(&mut bytes)?;
    let packet = bytes.strip_prefix(PURPOSE).context(INVALID)?;
    let (body, checksum) = packet.split_at(packet.len() - SHA256.output_len());
    ensure!(digest(&SHA256, body).as_ref() == checksum, INVALID);

    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: Only a complete, product-specific local envelope is accepted.
    // No description is requested. The output is owned and wiped by Output.
    let ok = unsafe {
        CryptUnprotectData(
            &input(body),
            ptr::null_mut(),
            &input(PURPOSE),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    ensure!(
        ok != 0,
        "Windows account vault key unavailable for this user"
    );
    let payload = Output(out);
    let key = payload.bytes()?.strip_prefix(PURPOSE).context(INVALID)?;
    ensure!(key.len() == KEY_LEN, INVALID);
    Vault::from_key(key)
}
