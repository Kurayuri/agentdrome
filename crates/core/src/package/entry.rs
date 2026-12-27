//! Static format checks only. Actual v1 discovery and the Cordis handshake
//! still have to match the approved component after the host admits it.
use super::{PackageManifest, PackageRuntime, invalid, limit, mismatch};
use agentdrome_contracts::{MAX_FRAME, Outcome};
use std::collections::BTreeMap;

fn text(bytes: &[u8]) -> bool {
    !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok_and(|s| !s.trim().is_empty())
}

fn script(bytes: &[u8]) -> bool {
    let Some(line) = bytes.iter().take(256).position(|b| *b == b'\n') else {
        return false;
    };
    let Ok(header) = std::str::from_utf8(&bytes[..line]) else {
        return false;
    };
    if header.contains(['\r', '\0']) || line + 1 >= bytes.len() {
        return false;
    }
    header
        .strip_prefix("#!")
        .and_then(|s| s.split_ascii_whitespace().next())
        .is_some_and(|s| s.starts_with('/') && s.len() > 1)
}

// Check the ELF header, native architecture and bounded program header table.
// Do not resolve the executable's interpreter or shared library paths.
fn native(bytes: &[u8]) -> bool {
    let machine = match std::env::consts::ARCH {
        "x86_64" => 62,
        "aarch64" => 183,
        _ => return false,
    };
    if bytes.len() < 64 || !bytes.starts_with(b"\x7fELF\x02\x01\x01") || !matches!(bytes[7], 0 | 3)
    {
        return false;
    }
    let short = |n| u16::from_le_bytes([bytes[n], bytes[n + 1]]);
    let long = |n| u64::from_le_bytes(bytes[n..n + 8].try_into().unwrap());
    let entry = long(24);
    let offset = long(32);
    let end = offset.saturating_add(u64::from(short(56)) * 56);
    if !matches!(short(16), 2 | 3)
        || short(18) != machine
        || bytes[20..24] != 1u32.to_le_bytes()
        || entry == 0
        || short(52) != 64
        || short(54) != 56
        || offset < 64
        || end > bytes.len() as u64
    {
        return false;
    }
    // A native entry must lie in the file-backed part of an executable LOAD.
    let mut executable = false;
    for header in (offset as usize..end as usize).step_by(56) {
        if bytes[header..header + 4] != 1u32.to_le_bytes() {
            continue;
        }
        let size = long(header + 32);
        if size > long(header + 40) || long(header + 8).saturating_add(size) > bytes.len() as u64 {
            return false;
        }
        executable |= bytes[header + 4] & 1 != 0
            && entry
                .checked_sub(long(header + 16))
                .is_some_and(|n| n < size);
    }
    executable
}

pub(super) fn check(package: &PackageManifest, files: &BTreeMap<String, Vec<u8>>) -> Outcome<()> {
    for component in &package.components {
        let bytes = files.get(&component.entry).ok_or_else(mismatch)?;
        let valid = match component.runtime {
            PackageRuntime::Cordis => {
                if bytes.len() > MAX_FRAME {
                    return Err(limit());
                }
                !bytes.starts_with(b"#!") && text(bytes)
            }
            PackageRuntime::ProcessV1 => {
                ![".mjs", ".mts", ".ts", ".js"]
                    .iter()
                    .any(|suffix| component.entry.ends_with(suffix))
                    && (native(bytes) || script(bytes))
            }
        };
        if !valid {
            return Err(invalid("Incompatible package component entry"));
        }
    }
    for page in package
        .navigation
        .iter()
        .filter_map(|item| item.page.as_ref())
    {
        if !text(files.get(page).ok_or_else(mismatch)?) {
            return Err(invalid("Expected a UTF-8 HTML page"));
        }
    }
    Ok(())
}
