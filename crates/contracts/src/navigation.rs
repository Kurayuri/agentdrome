//! Optional console hints. These describe routes into already granted capabilities.
//! They grant no access and contain no executable targets, URLs or action arguments.
use super::{Capability, Visibility, valid_id};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use unicode_general_category::{GeneralCategory, get_general_category};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NavigationEntry {
    pub version: u16,
    pub id: String,
    pub label: String,
    pub group: String,
    /// Repeat the same label on every entry in a plugin-scoped group. Each
    /// entry must stand alone after the host removes local-only capabilities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_label: Option<String>,
    pub icon: String,
    pub order: u16,
    /// All entries must be visible and selected on the current node.
    pub capabilities: Vec<String>,
    /// ID in the first capability's reviewed, declarative view catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
}

// Match plainLabel in the console: 1–32 Unicode scalar values, excluding Cc, Cf, Zl and Zp.
fn label(s: &str) -> bool {
    use GeneralCategory::{Control, Format, LineSeparator, ParagraphSeparator};
    !s.is_empty()
        && s.trim() == s
        && s.chars().count() <= 32
        && !s.chars().any(|c| {
            matches!(
                get_general_category(c),
                Control | Format | LineSeparator | ParagraphSeparator
            )
        })
}

impl NavigationEntry {
    pub fn new(
        id: &str,
        label: &str,
        group: &str,
        icon: &str,
        order: u16,
        capabilities: &[&str],
    ) -> Self {
        Self {
            version: 1,
            id: id.into(),
            label: label.into(),
            group: group.into(),
            icon: icon.into(),
            order,
            capabilities: capabilities.iter().map(|s| (*s).to_owned()).collect(),
            group_label: None,
            view: None,
        }
    }

    pub fn valid_for(&self, declared: &[Capability]) -> bool {
        self.version == 1
            && valid_id(&self.id)
            && label(&self.label)
            && valid_id(&self.group)
            && self.group_label.as_deref().is_none_or(label)
            && valid_id(&self.icon)
            && self.view.as_deref().is_none_or(valid_id)
            && (1..=16).contains(&self.capabilities.len())
            && self.capabilities.iter().collect::<BTreeSet<_>>().len() == self.capabilities.len()
            && self.capabilities.iter().all(|id| {
                declared
                    .iter()
                    .any(|c| &c.id == id && c.visibility != Visibility::Private)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Effect, Manifest};

    #[test]
    fn old_manifests_keep_their_wire_format() {
        let value = serde_json::to_value(Manifest::new("demo", "Demo", "")).unwrap();
        assert!(value.get("navigation").is_none());
        assert!(
            serde_json::from_value::<Manifest>(value)
                .unwrap()
                .navigation
                .is_empty()
        );
    }

    #[test]
    fn page_and_group_labels_follow_the_same_console_rules() {
        let offered = [Capability::new("demo.read", "Read", Effect::Read)];
        let entry = NavigationEntry::new("info", "摘要", "data", "chart", 10, &["demo.read"]);
        for hidden in ['\u{7f}', '\u{ad}', '\u{e0001}', '\u{2028}', '\u{2029}'] {
            let invalid = format!("a{hidden}b");
            let mut page = entry.clone();
            page.label = invalid.clone();
            assert!(!page.valid_for(&offered));
            let mut group = entry.clone();
            group.group_label = Some(invalid);
            assert!(!group.valid_for(&offered));
        }
        let mut page = entry;
        page.label = "📊".repeat(32);
        page.group_label = Some("分析 - 数据".to_owned());
        assert!(page.valid_for(&offered));
        page.label.push('图');
        assert!(!page.valid_for(&offered));
    }

    #[test]
    fn entries_require_matching_visible_capabilities_and_plain_labels() {
        let mut offered = vec![Capability::new("demo.read", "Read", Effect::Read)];
        let entry = NavigationEntry::new("info", "摘要", "data", "chart", 10, &["demo.read"]);
        assert!(entry.valid_for(&offered));
        assert!(!entry.valid_for(&[]));
        for invalid in ["", "  ", "name\n", "名\u{202e}字", &"A".repeat(33)] {
            assert!(
                !NavigationEntry {
                    label: invalid.into(),
                    ..entry.clone()
                }
                .valid_for(&offered)
            );
        }
        offered[0].visibility = Visibility::Private;
        assert!(!entry.valid_for(&offered));
        let mut encoded = serde_json::to_value(entry).unwrap();
        encoded["url"] = "https://example.invalid/".into();
        assert!(serde_json::from_value::<NavigationEntry>(encoded).is_err());
    }
}
