//! Decode in-memory descriptors made from well-known trustees. Never create
//! accounts or set permissions on files, processes or system objects.
use super::*;
use windows_sys::Win32::Security::{IsWellKnownSid, WinLocalServiceSid};

fn inspect(text: &str) -> Inspection {
    classify(&Descriptor::from_sddl(text).unwrap(), |owner| {
        // SAFETY: classify validates owner before invoking this callback.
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
