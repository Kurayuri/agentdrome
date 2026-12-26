//! A narrow allow-list diagnostic for a single directory. Preserve unknown
//! entries even after a broad grant, since denials and ordering matter.
use super::Inspection::{self, *};

#[derive(Clone, Copy)]
pub(super) enum Grant {
    Owner,
    System,
    Other,
}

pub(super) fn classify(entries: impl Iterator<Item = Option<Grant>>) -> Inspection {
    let (mut owner, mut system, mut other) = (false, false, false);
    for entry in entries {
        match entry {
            Some(Grant::Owner) => owner = true,
            Some(Grant::System) => system = true,
            Some(Grant::Other) => other = true,
            None => return OwnerMatchAclUnverified,
        }
    }
    if other {
        OwnerMatchDaclOtherGrant
    } else if owner {
        OwnerMatchDaclLimited
    } else if system {
        OwnerMatchAclUnverified
    } else {
        OwnerMatchDaclEmpty
    }
}

#[cfg(test)]
mod tests {
    use super::{Grant::*, *};

    #[test]
    fn empty_owner_and_other_grants_have_distinct_results() {
        assert_eq!(classify([].into_iter()), OwnerMatchDaclEmpty);
        let owner = [Some(Owner), Some(System)];
        assert_eq!(classify(owner.into_iter()), OwnerMatchDaclLimited);
        let shared = [Some(Other), Some(Owner)];
        assert_eq!(classify(shared.into_iter()), OwnerMatchDaclOtherGrant);
    }

    #[test]
    fn unsupported_entries_or_no_owner_access_cannot_prove_a_private_directory() {
        for entries in [
            vec![Some(System)],
            vec![None, Some(Owner)],
            vec![Some(Other), None],
        ] {
            assert_eq!(classify(entries.into_iter()), OwnerMatchAclUnverified);
        }
    }
}
