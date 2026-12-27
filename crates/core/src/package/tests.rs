mod filesystem;

use super::*;
use serde_json::{Value, json};

const PROCESS: &str = "bin/service";
const ENTRY: &str = "script/plugin.mjs";
const PAGE: &str = "ui/brief/index.html";
const APP: &[u8] = b"#!/bin/sh\n: > \"$0.started\"\nexit 1\n";
const SDK: &[u8] = include_bytes!("../../../../examples/cordis-minimal/plugin/plugin.mjs");
const SDK_MANIFEST: &[u8] =
    include_bytes!("../../../../examples/cordis-minimal/plugin/manifest.json");

type Files = BTreeMap<String, Vec<u8>>;

fn package() -> (Value, Files) {
    let brief: Value = serde_json::from_slice(SDK_MANIFEST).unwrap();
    let declaration = json!({
        "format":1,"id":"sample-suite","version":"1.0.0","minimum_host":env!("CARGO_PKG_VERSION"),
        "components":[
            {"runtime":"process_v1","entry":PROCESS,
             "manifest":{"id":"meter","name":"Meter","protocol":1,"version":"1.0.0",
                 "permissions":["read.local"],
                 "capabilities":[
                     {"id":"metric.read","title":"Read","effect":"read"},
                     {"id":"metric.write","title":"Write","effect":"write"}
                 ]}},
            {"runtime":"cordis","entry":ENTRY,"manifest":brief}
        ],
        "navigation":[{"plugin":"example-brief","capability":"brief.show","title":"简报",
            "page":PAGE,"queries":["brief.show","brief.help"]}]
    });
    let files = BTreeMap::from([
        (PROCESS.into(), APP.to_vec()),
        (ENTRY.into(), SDK.to_vec()),
        (PAGE.into(), b"<!doctype html><p>Review</p>".to_vec()),
    ]);
    (declaration, files)
}

fn complete(mut declaration: Value, mut files: Files) -> Files {
    declaration["resources"] = Value::Array(
        files
            .iter()
            .map(|(path, bytes)| json!({"path":path,"sha256":hex::encode(Sha256::digest(bytes))}))
            .collect(),
    );
    files.insert(ROOT.to_owned(), serde_json::to_vec(&declaration).unwrap());
    files
}

fn mixed() -> Files {
    let (doc, files) = package();
    complete(doc, files)
}

fn reject(edit: impl FnOnce(&mut Value, &mut Files)) {
    let (mut doc, mut files) = package();
    edit(&mut doc, &mut files);
    assert!(PackageCandidate::from_files(complete(doc, files)).is_err());
}

#[test]
fn distinct_runtimes_and_mixed_components_preserve_review_data() {
    for (keep, runtime) in [
        (ENTRY, PackageRuntime::Cordis),
        (PROCESS, PackageRuntime::ProcessV1),
    ] {
        let (mut doc, mut files) = package();
        doc.as_object_mut().unwrap().remove("navigation");
        doc["components"]
            .as_array_mut()
            .unwrap()
            .retain(|c| c["entry"] == keep);
        files.retain(|k, _| k == keep);
        let candidate = PackageCandidate::from_files(complete(doc, files)).unwrap();
        assert_eq!(candidate.manifest().components[0].runtime, runtime);
    }
    let mixed = PackageCandidate::from_files(mixed()).unwrap();
    let preview = mixed.manifest().clone();
    assert_eq!(preview.components[0].manifest.permissions, ["read.local"]);
    assert_eq!(
        preview.components[1].manifest.capabilities[0].inject,
        preview.components[1].manifest.requires
    );
    assert_eq!(preview.navigation[0].page.as_deref(), Some(PAGE));
    assert_eq!(mixed.resource(ENTRY).unwrap(), SDK);
    assert!(mixed.resource(ROOT).is_none());
    assert_eq!(
        serde_json::from_value::<PackageManifest>(serde_json::to_value(&preview).unwrap()).unwrap(),
        preview
    );
}

#[test]
fn complete_digest_binds_original_wire_and_every_declared_file() {
    let original = mixed();
    let first = PackageCandidate::from_files(original.clone()).unwrap();
    assert_eq!(
        first.size(),
        original.values().map(|v| v.len() as u64).sum::<u64>()
    );
    let mut whitespace = original.clone();
    whitespace.get_mut(ROOT).unwrap().push(b' ');
    let other = PackageCandidate::from_files(whitespace).unwrap();
    assert_eq!(first.manifest(), other.manifest());
    assert_ne!(first.sha256(), other.sha256());
    for path in [PROCESS, ENTRY, PAGE] {
        let mut changed = original.clone();
        changed.get_mut(path).unwrap().push(b' ');
        assert!(PackageCandidate::from_files(changed).is_err());
        let mut missing = original.clone();
        missing.remove(path);
        assert!(PackageCandidate::from_files(missing).is_err());
    }
    let mut extra = original;
    extra.insert("other".into(), vec![]);
    assert!(PackageCandidate::from_files(extra).is_err());
}

#[test]
fn duplicate_wire_keys_unknown_fields_and_declaration_drift_are_rejected() {
    let mut files = mixed();
    let raw = String::from_utf8(files[ROOT].clone()).unwrap();
    for replacement in [
        r#""format":1,"format":1"#,
        r#""format":1,"hook":"anything""#,
    ] {
        files.insert(
            ROOT.into(),
            raw.replace(r#""format":1"#, replacement).into_bytes(),
        );
        assert!(PackageCandidate::from_files(files.clone()).is_err());
    }
    reject(|d, _| d["components"][0]["manifest"]["install"] = json!("unknown"));
    reject(|d, _| d["components"][0]["runtime"] = json!("unknown"));
    reject(|d, _| d["components"][1]["manifest"]["id"] = json!("Meter"));
    reject(|d, _| d["components"][1]["manifest"]["protocol"] = json!(2));
    reject(|d, _| d["components"][1]["manifest"]["capabilities"][0]["effect"] = json!("write"));
    reject(|d, _| {
        d["components"][1]["manifest"]["capabilities"][0]["inject"] = json!(["unlisted"])
    });
    reject(|d, _| {
        d["components"][0]["manifest"]["capabilities"][0]["input_schema"] =
            json!({"$ref":"file:///external"})
    });
    reject(|d, _| d["components"][0]["manifest"]["permissions"] = json!(["a", "a"]));
    reject(|d, _| d["components"][0]["entry"] = json!(ENTRY));
    reject(|d, files| {
        d["components"][1]["entry"] = json!("alternate.ts");
        let bytes = files.remove(ENTRY).unwrap();
        files.insert("alternate.ts".into(), bytes);
    });
}

#[test]
fn incompatible_versions_program_formats_and_size_limits_fail_before_discovery() {
    for bad in [
        "",
        "1",
        "1.0",
        "1.0.1.2",
        "01.0.0",
        "1.-1.0",
        "1.2.a",
        "1.0.0+dev",
    ] {
        reject(|d, _| d["version"] = json!(bad));
    }
    reject(|d, _| d["minimum_host"] = json!("999999.0.0"));
    for bytes in [
        b"not a program".as_slice(),
        b"#!relative\nexit 0\n",
        b"\x7fELF\x01\x01",
    ] {
        reject(|_, files| {
            files.insert(PROCESS.into(), bytes.to_vec());
        });
    }
    reject(|_, files| {
        files.insert(ENTRY.into(), vec![0xff]);
    });
    reject(|_, files| {
        files.insert(ENTRY.into(), b"#!/bin/sh\nexit 0\n".to_vec());
    });
    reject(|_, files| {
        files.insert(
            ENTRY.into(),
            vec![b'x'; agentdrome_contracts::MAX_FRAME + 1],
        );
    });
    let mut files = mixed();
    files.insert(ROOT.into(), vec![b' '; MAX_MANIFEST_BYTES as usize + 1]);
    assert!(PackageCandidate::from_files(files).is_err());
}

#[test]
fn navigation_is_local_to_one_component_and_never_grants_write_or_private_queries() {
    reject(|d, _| d["navigation"][0]["plugin"] = json!("meter"));
    reject(|d, _| d["navigation"][0]["title"] = json!(" A "));
    reject(|d, _| d["navigation"][0]["page"] = json!(ENTRY));
    reject(|d, _| d["navigation"][0]["queries"] = json!(["brief.show", "brief.show"]));
    reject(|d, _| d["navigation"][0]["queries"] = json!(["metric.read"]));
    reject(|d, _| {
        d["components"][1]["manifest"]["capabilities"][1]["visibility"] = json!("private")
    });
    reject(|d, _| {
        d["navigation"][0] = json!({"plugin":"meter","capability":"metric.read",
        "title":"Meter","page":PAGE,"queries":["metric.write"]})
    });
    reject(|d, _| {
        d["navigation"][0].as_object_mut().unwrap().remove("page");
    });
}

#[test]
fn path_spelling_ownership_and_file_directory_aliases_must_be_unambiguous() {
    for path in [
        "",
        ".",
        "/outer",
        "../outer",
        "a/../b",
        "a//b",
        "a/./b",
        "a\\b",
        "a%2Fb",
        "a?b",
        "a\0b",
        "a. ",
        "manifest.json",
        "Manifest.json",
        "bin",
        "BIN/file",
        "bin/service/a",
    ] {
        reject(|_, files| {
            files.insert(path.into(), vec![1]);
        });
    }
    let mut files = mixed();
    let mut doc: Value = serde_json::from_slice(&files[ROOT]).unwrap();
    let duplicate = doc["resources"][0].clone();
    doc["resources"].as_array_mut().unwrap().push(duplicate);
    files.insert(ROOT.into(), serde_json::to_vec(&doc).unwrap());
    assert!(PackageCandidate::from_files(files).is_err());
}
