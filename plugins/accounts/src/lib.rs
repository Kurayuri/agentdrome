//! Account management and independent, read-only recommendation policies.
//! Only the registry binaries request vault access.
mod evidence;
pub mod registry;

use agentdrome_native_spec::{Identity, apps, lookup};
use agentdrome_plugin_sdk::{Call, Capability, Context, Effect, Manifest, Visibility};
use anyhow::{Context as _, Result, ensure};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Policy {
    Manual,
    Threshold,
    Health,
}

impl Policy {
    fn name(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Threshold => "threshold",
            Self::Health => "health",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Self::Manual => "手动选择账号",
            Self::Threshold => "剩余额度优先",
            Self::Health => "近期健康优先",
        }
    }
}

pub fn serve(policy: Policy) -> Result<()> {
    let mut plugin = Manifest::new(
        format!("account-{}", policy.name()),
        policy.title(),
        "仅提供本机受管原生账号建议，不刷新配额或切换登录",
    )
    .instance("default")
    .requires("account.list");
    for app in apps() {
        plugin = plugin.app(app);
    }
    if policy != Policy::Manual {
        plugin = plugin
            .requires("quota.targets")
            .requires("telemetry.quota_status");
    }
    let action=Capability::new("account.suggest",policy.title(),Effect::Read)
        .visibility(Visibility::Local).resource("account")
        .description("仅根据本机目录及已采集的同一绑定给出建议。不改变登录、下次启动或运行中的客户端。")
        .input(json!({"type":"object","additionalProperties":false,"properties":{
            "ids":{"type":"array","maxItems":128,"uniqueItems":true,"items":{"type":"string","minLength":1}},
            "group":{"type":"string","maxLength":64},"tag":{"type":"string","maxLength":64},
            "min_remaining":{"type":"number","minimum":0,"maximum":100,"default":20},
            "max_age_seconds":{"type":"integer","minimum":60,"maximum":86400,"default":3600}
        }}))
        .output(json!({"type":"object","required":["policy","scope","automatic","candidates","recommended_account_id","network"]}));
    agentdrome_plugin_sdk::serve(plugin.capability(action), move |ctx, call| {
        suggest(ctx, call, policy)
    })
}

#[derive(Deserialize)]
struct Account {
    id: Uuid,
    name: String,
    app: String,
    kind: String,
    custody: String,
    #[serde(default)]
    group: String,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Options {
    ids: Option<BTreeSet<Uuid>>,
    group: Option<String>,
    tag: Option<String>,
    min_remaining: Option<f64>,
    max_age_seconds: Option<i64>,
}

#[derive(Serialize, Default, Debug)]
struct Candidate {
    account_id: Uuid,
    name: String,
    eligible: bool,
    verified: bool,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_success_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remaining_percent: Option<f64>,
}

fn suggest(ctx: &mut Context, call: &Call, policy: Policy) -> Result<Value> {
    let adapter = lookup(&call.app).context("请在本机的默认应用实例操作")?;
    let shared_keyring = adapter.identity == Identity::SharedKeyring;
    ensure!(
        call.capability == "account.suggest"
            && call.node == call.local_node
            && !call.node.is_empty()
            && call.instance == "default",
        "请在本机的默认应用实例操作"
    );
    let options: Options =
        serde_json::from_value(call.input.clone()).context("账号筛选参数无效")?;
    let min = options.min_remaining.unwrap_or(20.0);
    let age = options.max_age_seconds.unwrap_or(3600);
    ensure!(
        (0.0..=100.0).contains(&min) && (60..=86400).contains(&age),
        "额度或时效范围无效"
    );
    let directory: Vec<Account> =
        serde_json::from_value(ctx.call("account.list", json!({}))?["accounts"].take())?;
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    for a in directory {
        ensure!(
            a.app == call.app && seen.insert(a.id),
            "账号目录与应用不一致"
        );
        if a.kind == "native"
            && a.custody == "local"
            && options.ids.as_ref().is_none_or(|ids| ids.contains(&a.id))
            && options.group.as_ref().is_none_or(|g| g == &a.group)
            && options.tag.as_ref().is_none_or(|t| a.tags.contains(t))
        {
            rows.push(Candidate {
                account_id: a.id,
                name: a.name,
                status: "manual".into(),
                ..Candidate::default()
            })
        }
    }
    let mut message = match policy {
        Policy::Manual => "由你手选。未查询登录或配额。",
        Policy::Threshold => "所有有效窗口须达到剩余阈值。按最低剩余比例从高到低排序。",
        Policy::Health => {
            "优先考虑最近核实成功且仍有余量的账号。最新查询失败时不采用较早的成功结果。"
        }
    };
    if policy != Policy::Manual && !rows.is_empty() {
        if shared_keyring {
            for row in &mut rows {
                row.status = "unverified".into();
            }
            message = "AGY 可能共享系统钥匙串，无法核实指定账号的登录。请在官方客户端手动核对。";
        } else if let Ok(proof) = evidence::Evidence::read(ctx, call) {
            let now = Utc::now().timestamp();
            for row in &mut rows {
                proof.check(row, policy, min, age, now);
            }
            rank(&mut rows, policy);
        } else {
            for row in &mut rows {
                row.status = "unavailable".into();
            }
            message = "无法完整读取本机配额目标或历史，暂不提供建议。";
        }
    }
    let recommendation = rows
        .iter()
        .find(|row| row.eligible)
        .map(|row| row.account_id);
    Ok(
        json!({"app":call.app,"policy":policy.name(),"scope":"advice","network":false,"automatic":false,
        "changes_default_login":false,"changes_managed_cli":false,"interrupts_tasks":false,
        "global_switch":"unsupported","system_keyring_may_be_shared":shared_keyring,
        "min_remaining":if policy==Policy::Threshold{Some(min)}else{None},
        "max_age_seconds":if policy==Policy::Manual{None}else{Some(age)},
        "message":message,"recommended_account_id":recommendation,"candidates":rows}),
    )
}

fn rank(rows: &mut [Candidate], policy: Policy) {
    rows.sort_by(|a, b| {
        let by_health = b.last_success_at.cmp(&a.last_success_at);
        let by_remaining = b
            .remaining_percent
            .unwrap_or(-1.)
            .total_cmp(&a.remaining_percent.unwrap_or(-1.));
        b.eligible.cmp(&a.eligible).then(match policy {
            Policy::Health => by_health.then(by_remaining),
            _ => by_remaining.then(by_health),
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn health_and_threshold_prioritize_different_evidence() {
        let mut rows = [
            Candidate {
                eligible: true,
                remaining_percent: Some(88.),
                last_success_at: Some(100),
                ..Candidate::default()
            },
            Candidate {
                eligible: true,
                remaining_percent: Some(47.),
                last_success_at: Some(200),
                ..Candidate::default()
            },
            Candidate {
                remaining_percent: Some(95.),
                last_success_at: Some(300),
                ..Candidate::default()
            },
        ];
        rank(&mut rows, Policy::Health);
        assert_eq!(rows[0].last_success_at, Some(200));
        rank(&mut rows, Policy::Threshold);
        assert_eq!(rows[0].remaining_percent, Some(88.));
    }
}
