//! This transport format preserves relative paths. It has no executable flags,
//! links, compression or metadata. The normal package validator owns all trust.
use super::*;
use agentdrome_core::package::{MAX_PACKAGE_BYTES, MAX_RESOURCES};
use std::{collections::BTreeMap, fs::File, os::unix::fs::FileExt};

const MAGIC: &[u8; 6] = b"ADPK1\n";

struct Reader {
    file: File,
    offset: u64,
    size: u64,
}

impl Reader {
    fn bytes(&mut self, length: usize) -> Outcome<Vec<u8>> {
        let end = self
            .offset
            .checked_add(length as u64)
            .filter(|end| *end <= self.size)
            .ok_or_else(invalid)?;
        let mut bytes = vec![0; length];
        self.file
            .read_exact_at(&mut bytes, self.offset)
            .map_err(storage)?;
        self.offset = end;
        Ok(bytes)
    }

    fn length(&mut self) -> Outcome<usize> {
        let size = self.bytes(4)?.try_into().map_err(|_| invalid())?;
        Ok(u32::from_be_bytes(size) as usize)
    }
}

pub(super) fn unpack(file: File) -> Outcome<PackageCandidate> {
    let size = file.metadata().map_err(storage)?.len();
    let mut reader = Reader {
        file,
        offset: 0,
        size,
    };
    if size > MAX_PACKAGE_BYTES || reader.bytes(MAGIC.len())? != MAGIC {
        return Err(invalid());
    }
    let mut files = BTreeMap::new();
    while reader.offset < size {
        let path_len = reader.length()?;
        let byte_len = reader.length()?;
        if files.len() > MAX_RESOURCES || !(1..=256).contains(&path_len) {
            return Err(invalid());
        }
        let path = String::from_utf8(reader.bytes(path_len)?).map_err(|_| invalid())?;
        if files
            .last_key_value()
            .is_some_and(|(prev, _)| prev >= &path)
        {
            return Err(invalid());
        }
        files.insert(path, reader.bytes(byte_len)?);
    }
    PackageCandidate::from_files(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn malformed(bytes: &[u8]) {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        assert!(unpack(file).is_err());
    }

    #[test]
    fn reject_truncation_duplicate_paths_and_trailing_headers_before_review() {
        malformed(b"");
        malformed(b"ADPK1\n\xff\xff\xff\xff");
        malformed(b"ADPK1\n\0\0\0\x01\xff\xff\xff\xffz");
        let one = b"\0\0\0\x01\0\0\0\x01ab".as_slice();
        malformed(&[MAGIC.as_slice(), one, one].concat());
        malformed(&[MAGIC.as_slice(), one, b"\0"].concat());
    }
}
