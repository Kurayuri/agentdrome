use super::*;
use std::cell::RefCell;

fn scope(name: &str) -> Address {
    Address {
        node: "here".into(),
        app: "demo".into(),
        instance: "main".into(),
        capability: name.into(),
        version: 1,
    }
}

fn service(addr: &Address, needs: &[&str]) -> Projection {
    Projection {
        selected: Some(ServiceKey::for_request(
            &addr.node,
            &addr.request(),
            "sample",
            addr.version,
        )),
        dependencies: needs.iter().map(|id| addr.dependency(id)).collect(),
        revision: None,
        withdrawal: 0,
        allowed: true,
    }
}

fn changes(changes: Vec<Change>) -> Vec<String> {
    changes
        .into_iter()
        .map(|change| {
            format!(
                "{}{}",
                if change.ready { "+" } else { "-" },
                change.key.capability
            )
        })
        .collect()
}

#[test]
fn publish_and_withdraw_in_opposite_orders_and_resolve_only_affected_targets() {
    let mut graph = Graph::default();
    let calls = RefCell::new(Vec::new());
    let project = |addr: &Address, online: bool| {
        calls.borrow_mut().push(addr.clone());
        match addr.capability.as_str() {
            "show" => service(addr, &["left", "right"]),
            "left" | "right" => service(addr, &["source"]),
            "source" if !online => Projection::default(),
            _ => service(addr, &[]),
        }
    };
    let root = scope("show");
    assert!(
        graph
            .observe(root.clone(), 0, |a| project(a, false))
            .is_empty()
    );
    assert_eq!(
        changes(graph.observe(scope("help"), 0, |a| project(a, false))),
        ["+help"]
    );
    let mut other = root.clone();
    other.instance = "elsewhere".into();
    assert_eq!(
        graph.observe(other.clone(), 0, |a| project(a, true)).len(),
        4
    );
    let stable = graph.vertices[&other].generation;
    let help = graph.vertices[&scope("help")].generation;
    let dirty = |addr: &Address, _: &Projection| addr == &scope("source");
    for epoch in 1..=100 {
        calls.borrow_mut().clear();
        let up = epoch % 2 == 1;
        let results = graph.update(epoch, dirty, |addr| project(addr, up));
        let actions = changes(results);
        if up {
            assert_eq!(actions, ["+source", "+left", "+right", "+show"]);
        } else {
            assert_eq!(actions, ["-show", "-right", "-left", "-source"]);
        }
        assert_eq!(calls.borrow().len(), 4);
        assert!(
            calls
                .borrow()
                .iter()
                .all(|a| a.instance == "main" && a.capability != "help")
        );
        assert_eq!(graph.vertices[&other].generation, stable);
        assert_eq!(graph.vertices[&scope("help")].generation, help);
    }
    assert!(
        graph
            .update(101, |_, _| false, |_| panic!("unrelated change"))
            .is_empty()
    );
    assert!(
        graph
            .observe(scope("late"), 3, |_| panic!("stale snapshot"))
            .is_empty()
    );
    assert!(!graph.vertices.contains_key(&scope("late")));
}

#[test]
fn replacement_uses_old_order_for_disposal_and_new_order_for_admission() {
    let mut graph = Graph::default();
    let old = |a: &Address| {
        service(
            a,
            if a.capability == "show" {
                &["before"]
            } else {
                &[]
            },
        )
    };
    let new = |a: &Address| {
        service(
            a,
            if a.capability == "show" {
                &["after"]
            } else {
                &[]
            },
        )
    };
    let first = graph.observe(scope("show"), 1, old);
    let generation = first[1].generation;
    assert_eq!(changes(first), ["+before", "+show"]);
    let replaced = graph.update(2, |a, _| a.capability == "show", new);
    assert_eq!(replaced[0].generation, generation);
    assert!(replaced[3].generation > generation);
    assert_eq!(changes(replaced), ["-show", "-before", "+after", "+show"]);
    assert!(!graph.vertices.contains_key(&scope("before")));
    assert!(graph.update(3, |_, _| true, new).is_empty());
}

#[test]
fn cycles_do_not_activate_or_loop_and_disconnected_roots_survive() {
    let mut graph = Graph::default();
    let project = |a: &Address, cycle: bool| match a.capability.as_str() {
        "show" => service(a, &["a"]),
        "a" => service(a, &["b"]),
        "b" if cycle => service(a, &["a"]),
        _ => service(a, &[]),
    };
    let dirty = |a: &Address, _: &Projection| a.capability == "b";
    graph.observe(scope("help"), 1, |a| project(a, false));
    graph.observe(scope("show"), 1, |a| project(a, false));
    let previous = graph.vertices[&scope("show")].generation;
    assert_eq!(
        changes(graph.update(2, dirty, |a| project(a, true))),
        ["-show", "-a", "-b"]
    );
    assert!(graph.vertices[&scope("show")].generation > previous);
    assert!(graph.vertices[&scope("help")].ready);
    assert!(graph.update(3, dirty, |a| project(a, true)).is_empty());
    assert_eq!(
        changes(graph.update(4, dirty, |a| project(a, false))),
        ["+b", "+a", "+show"]
    );
}

#[test]
fn an_evicted_activation_does_not_reuse_its_old_generation() {
    let mut graph = Graph::default();
    let project = |a: &Address| service(a, &[]);
    let first = graph.observe(scope("greet"), 0, project);
    // Simulate pressure without constructing hundreds of unrelated plugins.
    graph.roots.clear();
    assert_eq!(
        changes(graph.observe(scope("replace"), 0, project)),
        ["-greet", "+replace"]
    );
    let again = graph.observe(scope("greet"), 0, project);
    assert!(again[0].generation > first[0].generation);
    assert!(
        graph
            .observe(scope("greet"), 0, |_| panic!("duplicate activation"))
            .is_empty()
    );
}

#[test]
fn excessive_projection_does_not_teardown_an_unrelated_service() {
    let mut graph = Graph::default();
    graph.observe(scope("help"), 1, |a| service(a, &[]));
    let excess = |a: &Address| {
        let mut v = service(a, &[]);
        if a.capability == "oversized" {
            v.dependencies = (0..=MAX_VERTICES)
                .map(|i| a.dependency(&i.to_string()))
                .collect();
        }
        v
    };
    assert!(graph.observe(scope("oversized"), 1, excess).is_empty());
    assert!(graph.vertices[&scope("help")].ready);
    assert_eq!(graph.vertices.len(), 1);
    graph.observe(scope("oversized"), 1, |a| service(a, &[]));
    let result = graph.update(2, |a, _| a.capability == "oversized", excess);
    assert_eq!(changes(result), ["-oversized"]);
    assert!(graph.vertices[&scope("help")].ready);
}

#[test]
fn rotating_diagnostics_never_withdraw_resident_scopes() {
    let mut graph = Graph::default();
    let live = scope("active");
    let resolve = |addr: &Address| service(addr, &[]);
    let change = graph.observe(live.clone(), 1, resolve).remove(0);
    graph.retain(&change.key);
    // Fill the remaining observation cache without testing the cost of
    // 500 redundant publications.
    for n in 1..MAX_ROOTS {
        graph.roots.push_back(scope(&format!("diagnostic{n}")));
    }
    graph.observe(scope("another"), 1, resolve);
    assert!(graph.ready(&change.key, change.generation));
    let dropped = graph.update(2, |addr, _| addr == &live, |_| Projection::default());
    assert_eq!(changes(dropped), ["-active"]);
    assert!(graph.resident.is_empty());
}
