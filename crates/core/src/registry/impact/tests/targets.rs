use super::*;
use crate::{policy::Group, registry::release::Version};

fn alternatives() -> Registry {
    let mut r = registry([
        provider("one", "meter").capability(read("quota")),
        provider("two", "meter").capability(read("quota")),
        consumer("brief", "show", "meter").capability(read("help")),
        provider("private", "unrelated")
            .app("elsewhere")
            .instance("not-for-review"),
    ]);
    r.config
        .bindings
        .push(bind("one", "meter", "app", "default"));
    r.config
        .bindings
        .push(bind("one", "meter", "app", "second"));
    r.config
        .bindings
        .push(bind("one", "meter", "elsewhere", "not-for-review"));
    r
}

#[test]
fn a_target_switch_includes_indirect_consumers_only_in_that_instance() {
    let r = alternatives();
    let mut next = r.clone();
    next.config.bindings[1].plugin = "two".into();
    let report = r
        .impact(
            &next,
            &Grants::default(),
            NODE,
            Focus::Instance("app", "second"),
        )
        .unwrap();
    assert_eq!(report["summary"]["switch"], 2);
    let indirect = row(&report, "show");
    assert_eq!(indirect["instance"], "second");
    assert_eq!(indirect["scope"], "target");
    assert_eq!(indirect["before"]["plugin"], "brief");
    assert_eq!(indirect["after"]["plugin"], "brief");
    assert_eq!(indirect["before"]["chain"][1]["plugin"], "one");
    assert_eq!(indirect["after"]["chain"][1]["plugin"], "two");
    for hidden in ["elsewhere", "not-for-review", "default", "help", "quota"] {
        assert!(!report.to_string().contains(hidden));
    }
    next.config.bindings.remove(1);
    let unbound = compare(&r, &next);
    assert_eq!(unbound["summary"]["pause"], 2);
    assert_eq!(row(&unbound, "meter")["reason"], "ambiguous");
}

#[test]
fn an_application_family_uses_only_default_and_never_lists_another_app() {
    let mut r = alternatives();
    r.config.bindings.remove(1);
    r.groups.push(Group {
        members: &["meter", "quota"],
        scope: Scope::Application,
    });
    let mut next = r.clone();
    next.config.bindings[0].plugin = "two".into();
    let report = r
        .transfer_impact(&next, &Grants::default(), NODE, Some("app"))
        .unwrap();
    assert_eq!(report["summary"]["switch"], 3);
    let sibling = row(&report, "quota");
    assert_eq!(sibling["instance"], "default");
    assert_eq!(sibling["scope"], "application");
    assert_eq!(sibling["before"]["plugin"], "one");
    assert_eq!(sibling["after"]["plugin"], "two");
    assert!(!report.to_string().contains("elsewhere"));
    assert!(!report.to_string().contains("not-for-review"));
}

#[test]
fn a_transfer_uses_the_same_cutover_and_leaves_the_source_lease_intact() {
    let mut r = alternatives();
    r.groups.push(Group {
        members: &["meter", "quota"],
        scope: Scope::Global,
    });
    r.config.bindings = vec![bind("one", "meter", "", "")];
    r.projected_enabled("two", false).unwrap();
    let lease = r.lease("one");
    let draft = r.cutover_candidate("one", "two", &["meter", "quota"]);
    let report = r
        .transfer_impact(&draft, &Grants::default(), NODE, None)
        .unwrap();
    let record = row(&report, "meter");
    assert_eq!(record["scope"], "global");
    assert_eq!(record["before"]["plugin"], "one");
    assert_eq!(record["after"]["plugin"], "two");
    assert_eq!(row(&report, "quota")["kind"], "switch");
    assert!(r.plugin("one").unwrap().info.enabled);
    assert_eq!(r.config.bindings[0].plugin, "one");
    lease.check().unwrap();
}

#[test]
fn a_program_change_uses_the_new_digest_and_drops_grants_before_projection() {
    let mut r = affected();
    r.plugins
        .get_mut("meter")
        .unwrap()
        .info
        .manifest
        .capabilities[0]
        .visibility = Visibility::Private;
    let brief = r.plugins.get_mut("brief").unwrap();
    brief.info.grants.push("meter.read".into());
    let candidate = Version {
        hash: "f".repeat(64),
        manifest: brief.info.manifest.clone(),
    };
    r.config.installed.insert("brief".into(), "a".repeat(64));
    let report = r
        .program_impact(&Grants::default(), NODE, &candidate, true)
        .unwrap();
    assert_eq!(report["summary"]["pause"], 2);
    assert_eq!(report["summary"]["change"], 1);
    assert_eq!(report["grants"][0]["removed"], json!(["meter.read"]));
    assert_eq!(row(&report, "render")["reason"], "forbidden");
    assert_eq!(row(&report, "brief.help")["reason"], "program_changed");
    assert_eq!(r.plugin("brief").unwrap().info.grants, ["meter.read"]);
    let no_install = r
        .program_impact(&Grants::default(), NODE, &candidate, false)
        .unwrap();
    assert_eq!(no_install["changes"], json!([]));
}
