//! An explicit local diagnostic reads pinned files and registry metadata.
//! It never executes a program, changes grants or probes external services.
use super::{Plugin, Registry};
use agentdrome_contracts::{BindingScope, ExecutionKind, Invoke};
use serde_json::{Value, json};
use std::collections::BTreeSet;

impl Plugin {
    pub(crate) fn execution_kind(&self) -> ExecutionKind {
        self.program.kind()
    }
}

impl crate::Core {
    /// In-memory counters only. Does not resolve services or run plugin code.
    pub fn runtime_metrics(&self) -> Value {
        self.lifecycle.metrics.snapshot()
    }
}

impl Registry {
    pub(crate) fn diagnostics(&self) -> Value {
        let mut issues = Vec::new();
        let mut targets = BTreeSet::new();
        for p in self.plugins.values() {
            let info = self.advertised(p);
            let m = &info.manifest;
            let id = p.id();
            if let Some(code) = self.name_conflict(id) {
                let owns_data = self.config.bindings.iter().any(|b| {
                    b.plugin == id
                        && self.migration_required(&b.capability)
                        && !self.builtin_only.contains_key(b.capability.as_str())
                });
                let repair = if owns_data {
                    "同名插件仍绑定受保护数据。停服并保留整个数据目录，使用原发行版核对并交接数据，然后解除旧登记再升级。不要删除原库或改写绑定"
                } else if code == "bundled_name_conflict" {
                    "同名实现已隔离。核对绑定后停用、解绑并卸载外部插件"
                } else {
                    "原数据仍在。请停服并手动归档 data/<插件 ID> 后重启"
                };
                issues.push(json!({"code":code,"plugin":id,"source":p.source,"execution":info.execution,"detail":info.error,"repair":repair}));
                continue;
            }
            if self.verify_executable(p).is_err() {
                let repair = if p.is_distribution() {
                    "恢复当前发行版中的配套程序"
                } else {
                    "从可信来源重装相同摘要的程序，或回退到保留版本"
                };
                issues.push(json!({"plugin":id,"code":"file_changed","source":p.source,"execution":info.execution,"repair":repair}));
            } else if info.status == "failed" {
                issues.push(
                    json!({"plugin":id,"code":"discovery_failed","detail":info.error,
                    "repair":"核对程序版本、协议和执行权限，修复后重新发现"}),
                );
            } else if let Some(error) = info.error {
                issues.push(json!({"plugin":id,"code":"incomplete_group","detail":error,
                    "repair":"使用支持完整能力组及其作用范围的实现"}));
            }
            if info.execution == Some(ExecutionKind::Builtin) && info.status == "ready" {
                for capability in &m.capabilities {
                    if self.verify_service(p, &capability.id).is_err() {
                        issues.push(json!({"plugin":id,"code":"builtin_failed",
                            "capability":capability.id,"source":p.source,"execution":info.execution,
                            "repair":"核查内置实现的故障，修复后停用再启用该插件"}));
                    }
                }
            }
            if !info.missing_grants.is_empty() {
                issues.push(json!({"plugin":id,"code":"missing_grants","capabilities":info.missing_grants,
                    "repair":"核对依赖是否需要使用，再在本机用 plugin authorize 明确列出全部保留的授权"}));
            }
            if info.status != "ready" {
                continue;
            }
            let unavailable: Vec<_> = m
                .requires
                .iter()
                .filter(|dep| self.dependency_providers(dep).next().is_none())
                .collect();
            if !unavailable.is_empty() {
                issues.push(
                    json!({"plugin":id,"code":"missing_dependencies","capabilities":unavailable,
                    "repair":"按需启用提供该依赖的兼容插件，可选依赖可保持停用"}),
                );
            }
            for cap in &m.capabilities {
                let group = self.group(&cap.id);
                if group.is_some_and(|g| g.members[0] != cap.id) {
                    continue;
                }
                let default_app = String::new();
                let default_instance = String::from("default");
                for app in m
                    .apps
                    .iter()
                    .chain(m.apps.is_empty().then_some(&default_app))
                {
                    for instance in m
                        .instances
                        .iter()
                        .chain(m.instances.is_empty().then_some(&default_instance))
                    {
                        // Limit work on unusually broad, third-party manifests.
                        if targets.len() >= 4096 {
                            break;
                        }
                        targets.insert((cap.id.clone(), app.clone(), instance.clone()));
                    }
                }
            }
        }
        if targets.len() >= 4096 {
            issues.push(json!({"code":"diagnostic_limit","repair":"仅检查了前 4096 个候选目标，请按能力和目标逐项检查其余绑定"}));
        }
        for group in &self.groups {
            let member = group.members[0];
            if group.scope == BindingScope::Global
                && self.stateful.contains(member)
                && !self
                    .config
                    .bindings
                    .iter()
                    .any(|b| group.members.contains(&b.capability.as_str()))
            {
                let advice = if self.config.initialized.contains(member)
                    || group
                        .members
                        .iter()
                        .any(|id| self.config.migrated.contains(*id))
                {
                    "受保护的绑定缺失，请停机核对完整状态备份后恢复。".to_owned()
                } else {
                    format!(
                        "旧目录未指定唯一实现。核对原数据位置，使用 plugin bind {member} <原实现> 预演首次全局绑定。"
                    )
                };
                issues.push(
                    json!({"code":"missing_global_owner","capability":member,"repair":advice}),
                );
            }
        }
        let mut checked = BTreeSet::new();
        for b in &self.config.bindings {
            let group = self.group(&b.capability);
            let first = group.map_or(b.capability.as_str(), |g| g.members[0]);
            if !checked.insert((first, &b.plugin, &b.app, &b.instance)) {
                continue;
            }
            let mut request = Invoke::new(&b.capability, Value::Null).app(&b.app);
            if !b.instance.is_empty() {
                request.instance.clone_from(&b.instance);
            }
            let optional = group.is_none()
                && self.stateful.contains(first)
                && self.plugins.get(&b.plugin).is_some_and(|p| {
                    p.info.status == "ready" && p.info.manifest.find(first).is_none()
                });
            // A verified transfer can pin the group for all applications.
            // A caller must still specify an app, so inspect the fallback
            // itself instead of issuing a query with an empty target.
            let available = if let Some(g) = group
                && g.scope == BindingScope::Application
                && b.app.is_empty()
                && self.migration_required(first)
            {
                self.plugins.get(&b.plugin).is_some_and(|p| {
                    p.info.status == "ready"
                        && p.info.manifest.apps.is_empty()
                        && g.incompatibility(&p.info.manifest).is_none()
                })
            } else {
                self.select(&request).map(Plugin::id).ok() == Some(&b.plugin)
            };
            if !optional && !available {
                issues.push(json!({"plugin":b.plugin,"code":"unavailable_binding","capability":first,
                    "app":b.app,"instance":b.instance,"repair":"恢复绑定实现或核对作用范围后重新绑定整组能力"}));
            }
        }
        for (cap, app, instance) in targets {
            let mut request = Invoke::new(&cap, Value::Null).app(&app);
            request.instance.clone_from(&instance);
            if self.select(&request).is_err_and(|e| e.code == "ambiguous") {
                issues.push(
                    json!({"code":"ambiguous","capability":cap,"app":app,"instance":instance,
                    "repair":"为该目标显式选择实现，或停用不再使用的候选"}),
                );
            }
        }
        json!({"checked":self.plugins.len(),"issues":issues})
    }
}
