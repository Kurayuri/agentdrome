//! The logical tree is checked before looking up any declared resource.
//! Names have a single spelling even when uploaded from a case-folding host.
use super::{MAX_COMPONENTS, MAX_RESOURCES, PackageManifest, PackageRuntime, ROOT, invalid, limit};
use crate::check_manifest;
use agentdrome_contracts::{Effect, NavigationEntry, Outcome, Visibility, valid_id};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Inventory {
    /// Parent path (empty for the package root) -> exact set of direct children.
    pub dirs: BTreeMap<String, BTreeSet<String>>,
    pub executable: BTreeSet<String>,
}

fn version(text: &str) -> Outcome<[u64; 3]> {
    let bad = || invalid("Expected a package version in major.minor.patch form");
    let mut parts = text.split('.');
    let mut out = [0; 3];
    for field in &mut out {
        let part = parts.next().ok_or_else(bad)?;
        if !part.bytes().all(|b| b.is_ascii_digit()) || (part.len() > 1 && part.starts_with('0')) {
            return Err(bad());
        }
        *field = part.parse().map_err(|_| bad())?;
    }
    if parts.next().is_some() {
        return Err(bad());
    }
    Ok(out)
}

fn valid_segment(segment: &str) -> bool {
    (1..=128).contains(&segment.len())
        && !segment.starts_with('.')
        && !segment.ends_with('.')
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl Inventory {
    fn add(&mut self, seen: &mut BTreeMap<String, (String, bool)>, path: &str) -> Outcome<()> {
        if path.len() > 256 || path.split('/').count() > 16 {
            return Err(limit());
        }
        let mut prefix = String::new();
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            if !valid_segment(part) {
                return Err(invalid("Invalid package resource path"));
            }
            self.dirs
                .entry(prefix.clone())
                .or_default()
                .insert(part.into());
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            let directory = parts.peek().is_some();
            let old = seen.insert(prefix.to_ascii_lowercase(), (prefix.clone(), directory));
            if let Some((name, was_dir)) = old
                && (!directory || !was_dir || name != prefix)
            {
                return Err(invalid("Ambiguous or duplicate package resource path"));
            }
        }
        Ok(())
    }

    pub fn check(package: &PackageManifest) -> Outcome<Self> {
        if package.format != 1 || !valid_id(&package.id) {
            return Err(invalid("Unsupported package format or invalid identifier"));
        }
        version(&package.version)?;
        if version(&package.minimum_host)? > version(env!("CARGO_PKG_VERSION"))? {
            return Err(invalid("Package requires a newer host"));
        }
        if !(1..=MAX_COMPONENTS).contains(&package.components.len())
            || !(1..=MAX_RESOURCES).contains(&package.resources.len())
            || package.navigation.len() > MAX_RESOURCES
        {
            return Err(limit());
        }
        let mut result = Self::default();
        let mut paths = BTreeMap::new();
        let mut resources = BTreeMap::new();
        result.add(&mut paths, ROOT)?;
        for resource in &package.resources {
            result.add(&mut paths, &resource.path)?;
            if resource.sha256.len() != 64
                || !resource
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(invalid("Invalid resource SHA-256"));
            }
            resources.insert(&resource.path, &resource.sha256);
        }
        let mut ids = BTreeSet::new();
        let mut programs = BTreeSet::new();
        for component in &package.components {
            let m = &component.manifest;
            let hash = resources
                .get(&component.entry)
                .ok_or_else(|| invalid("Unlisted component entry"))?;
            if component.entry.starts_with("ui/")
                || !ids.insert(m.id.to_ascii_lowercase())
                || !programs.insert(*hash)
            {
                return Err(invalid("Duplicate component identity or invalid entry"));
            }
            check_manifest(m)?;
            if m.capabilities.iter().any(|c| c.title.trim().is_empty())
                || m.name.trim().is_empty()
                || m.version.trim().is_empty()
            {
                return Err(invalid(
                    "Missing component name, version or capability title",
                ));
            }
            match component.runtime {
                PackageRuntime::ProcessV1 => {
                    result.executable.insert(component.entry.clone());
                }
                PackageRuntime::Cordis => {
                    if !component.entry.ends_with(".mjs")
                        || m.requires.len() > 256
                        || m.requires.iter().any(|id| id.starts_with("plugin."))
                        || m.capabilities.iter().any(|c| c.effect != Effect::Read)
                    {
                        return Err(invalid("Expected a prebuilt read-only Cordis v1 component"));
                    }
                }
            }
        }
        navigation(package, &resources)?;
        Ok(result)
    }
}

fn navigation(package: &PackageManifest, resources: &BTreeMap<&String, &String>) -> Outcome<()> {
    let mut links = BTreeSet::new();
    let mut counts = BTreeMap::new();
    for item in &package.navigation {
        let owner = package
            .components
            .iter()
            .find(|c| c.manifest.id == item.plugin)
            .ok_or_else(|| invalid("Unknown package navigation owner"))?;
        let count = counts.entry(&item.plugin).or_insert(0);
        *count += 1;
        // Reuse the console label and visibility rules. This projection is
        // checked only; it does not register or modify a v1 navigation entry.
        let entry = NavigationEntry::new(
            "entry",
            &item.title,
            "package",
            "page",
            0,
            &[&item.capability],
        );
        if *count > 16
            || !links.insert((&item.plugin, &item.capability))
            || !entry.valid_for(&owner.manifest.capabilities)
            || item.page.as_ref().is_some_and(|page| {
                !page.starts_with("ui/")
                    || !page.ends_with(".html")
                    || !resources.contains_key(page)
            })
            || (item.page.is_none() && !item.queries.is_empty())
        {
            return Err(invalid("Invalid or duplicate package navigation entry"));
        }
        let mut seen = BTreeSet::new();
        if item.queries.len() > 16
            || item.queries.iter().any(|id| {
                !seen.insert(id)
                    || !owner.manifest.find(id).is_some_and(|cap| {
                        cap.effect == Effect::Read && cap.visibility == Visibility::Public
                    })
            })
        {
            return Err(invalid(
                "Page queries must name public reads of their own component",
            ));
        }
    }
    Ok(())
}
