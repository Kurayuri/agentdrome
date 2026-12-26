//! Decode in-memory descriptors made from well-known trustees. Never create
//! accounts or set permissions on files, processes or system objects.
use super::*;
use windows_sys::Win32::Security::{
    Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
    WinLocalServiceSid,
};

fn inspect(text: &str) -> Inspection {
    let sddl: Vec<_> = text.encode_utf16().chain([0]).collect();
    let mut raw = null_mut();
    // SAFETY: the string is terminated and the allocated descriptor is
    // adopted by the same owner used for the GetSecurityInfo result.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut raw,
            null_mut(),
        )
    };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    assert!(!raw.is_null());
    Descriptor(raw)
        .inspect(|owner| {
            // SAFETY: inspect validates owner before invoking this callback.
            Some(unsafe { IsWellKnownSid(owner, WinLocalServiceSid) } != 0)
        })
        .unwrap()
}

#[test]
fn no_dacl_is_not_an_empty_dacl() {
    assert_eq!(inspect("O:LS"), OwnerMatchDaclUnrestricted);
    assert_eq!(inspect("O:LSD:"), OwnerMatchDaclEmpty);
    assert_eq!(inspect("O:SYD:(A;;FA;;;WD)"), OwnerMismatch);
}

#[test]
fn ordinary_allows_distinguish_owner_and_system_from_other_trustees() {
    assert_eq!(inspect("O:LSD:(A;;FA;;;LS)"), OwnerMatchDaclLimited);
    assert_eq!(
        inspect("O:LSD:(A;OICI;FA;;;LS)(A;;FA;;;SY)"),
        OwnerMatchDaclLimited
    );
    assert_eq!(
        inspect("O:LSD:(A;;FA;;;LS)(A;;FR;;;WD)"),
        OwnerMatchDaclOtherGrant
    );
    assert_eq!(inspect("O:LSD:(A;ID;FW;;;BA)"), OwnerMatchDaclOtherGrant);
}

#[test]
fn neither_deny_rules_nor_inherit_only_grants_count_as_ordinary_allows() {
    for text in [
        "O:LSD:(D;;FR;;;WD)(A;;FA;;;LS)",
        "O:LSD:(A;;FA;;;WD)(D;;FW;;;LS)",
        "O:LSD:(A;;FA;;;LS)(A;OICIIO;FR;;;WD)",
        "O:LSD:(A;;FA;;;SY)",
    ] {
        assert_eq!(inspect(text), OwnerMatchAclUnverified);
    }
}
