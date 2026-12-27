use super::{
    super::{Account, label},
    Assignment, Row, Summary,
};
use agentdrome_plugin_sdk::Role;
use anyhow::{Context, Result, anyhow, ensure};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

fn uuid(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
}

fn timestamp(at: i64) -> bool {
    (1..=253_402_300_799).contains(&at)
}

fn positive(id: u64) -> bool {
    (1..i64::MAX as u64).contains(&id)
}

fn public(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    ![
        "bearer ",
        "authorization:",
        "api_key=",
        "api-key=",
        "token=",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
        && !lower
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-')
            .any(|word| word.starts_with("sk-"))
}

pub(super) fn labels(a: &Account) -> impl Iterator<Item = &str> {
    [&a.name, &a.group]
        .into_iter()
        .chain(&a.tags)
        .map(String::as_str)
}

pub(super) fn account(a: &Account, role: Role) -> Result<()> {
    ensure!(
        uuid(&a.id)
            && positive(a.revision)
            && agentdrome_native_spec::lookup(&a.app).is_some()
            && matches!(
                (a.kind.as_str(), a.status.as_str()),
                ("native", "login_required") | ("api_key", "unavailable")
            ),
        "账号标识、类型、状态或修订无效"
    );
    ensure!(
        !a.name.trim().is_empty()
            && a.name.len() <= 256
            && !a.name.chars().any(char::is_control)
            && label(&a.group)? == a.group
            && a.tags.len() <= 32
            && a.tags.iter().collect::<BTreeSet<_>>().len() == a.tags.len()
            && labels(a).all(public),
        "账号公开字段无效或疑似含有凭据"
    );
    for tag in &a.tags {
        ensure!(
            !tag.is_empty() && !tag.contains([',', '，']) && label(tag)? == *tag,
            "账号标签无效"
        );
    }
    ensure!(
        a.supported()
            && ((a.custody == "local" && a.nodes.is_empty())
                || (a.custody == "hub"
                    && role == Role::Hub
                    && a.nodes.len() <= 128
                    && a.nodes.iter().all(|id| uuid(id))
                    && a.nodes.windows(2).all(|pair| pair[0] < pair[1]))),
        "账号托管位置或授权节点无效"
    );
    ensure!(
        a.expiry
            .iter()
            .all(|(node, at)| a.nodes.contains(node) && timestamp(*at)),
        "节点授权期限无效"
    );
    Ok(())
}

pub(super) fn check(row: &Row, role: Role) -> Result<()> {
    match row {
        Row::Current { account: a } => account(a, role)?,
        Row::Retired { id } => ensure!(uuid(id), "已删除账号 ID 无效"),
        Row::Assignment { entry: e } => {
            ensure!(
                role == Role::Hub
                    && positive(e.id)
                    && timestamp(e.at)
                    && positive(e.revision)
                    && uuid(&e.actor)
                    && uuid(&e.account_id)
                    && uuid(&e.node)
                    && e.previous_expiry.is_none_or(timestamp)
                    && e.expires_at.is_none_or(timestamp)
                    && match e.event.as_str() {
                        "grant" => e.previous_expiry.is_none(),
                        "revoke" => e.expires_at.is_none(),
                        "renew" => e.previous_expiry != e.expires_at,
                        _ => false,
                    },
                "授权审计字段无效"
            );
        }
    }
    Ok(())
}

pub(super) fn parse(rows: &[Value], role: Role) -> Result<Vec<Row>> {
    rows.iter()
        .map(|value| {
            let row =
                serde_json::from_value(value.clone()).map_err(|_| anyhow!("账号快照字段无效"))?;
            ensure!(serde_json::to_value(&row)? == *value, "账号快照格式不规范");
            check(&row, role)?;
            Ok(row)
        })
        .collect()
}

pub(super) fn records(rows: &[Row]) -> Result<Summary> {
    let mut stats = Summary::default();
    let mut current = BTreeMap::new();
    let mut retired = BTreeSet::new();
    let mut latest: BTreeMap<_, &Assignment> = BTreeMap::new();
    let mut last_id = 0;
    for row in rows {
        match row {
            Row::Current { account: a } => {
                ensure!(
                    retired.is_empty() && last_id == 0 && current.insert(&a.id, a).is_none(),
                    "账号次序或 ID 冲突"
                );
                stats.accounts += 1;
                stats.grants += a.nodes.len();
                if a.kind == "native" {
                    stats.native += 1;
                } else {
                    stats.api_keys += 1;
                }
            }
            Row::Retired { id } => {
                ensure!(
                    last_id == 0
                        && !current.contains_key(id)
                        && retired.last().is_none_or(|previous| *previous < id),
                    "已删除账号次序或 ID 冲突"
                );
                retired.insert(id);
                stats.retired += 1;
            }
            Row::Assignment { entry: e } => {
                ensure!(
                    e.id > last_id
                        && (retired.contains(&e.account_id)
                            || current
                                .get(&e.account_id)
                                .is_some_and(|a| a.custody == "hub" && a.revision >= e.revision)),
                    "授权审计次序或归属无效"
                );
                last_id = e.id;
                stats.assignments += 1;
                // Older registries predate auditing. Validate known transitions
                // without inventing grants for previously authorized nodes.
                if let Some(previous) = latest.insert((&e.account_id, &e.node), e) {
                    ensure!(
                        previous.revision <= e.revision
                            && (previous.event == "revoke") == (e.event == "grant")
                            && previous.expires_at == e.previous_expiry,
                        "授权审计前后不一致"
                    );
                }
            }
        }
    }
    for ((id, node), event) in latest {
        let actual = current
            .get(id)
            .filter(|a| a.nodes.contains(node))
            .map(|a| a.expiry.get(node).copied());
        let expected = (event.event != "revoke").then_some(event.expires_at);
        ensure!(actual == expected, "授权审计与账号状态不一致");
    }
    stats.reauthorize = stats.api_keys;
    Ok(stats)
}

pub(super) fn page(input: &Value, role: Role) -> Result<&Value> {
    ensure!(
        input.as_object().is_some_and(|obj| obj.len() == 1),
        "账号交接输入无效"
    );
    let page = &input["page"];
    let fields = page.as_object().context("缺少账号交接页")?;
    let first = page["offset"] == 0;
    let keys = [
        "schema", "snapshot", "total", "offset", "previous", "rows", "digest", "next",
    ];
    ensure!(
        keys.iter().all(|k| fields.contains_key(*k))
            && fields.len() == keys.len() + usize::from(first),
        "账号交接页字段无效"
    );
    if first {
        let meta = &page["migration"];
        let summary: Summary = serde_json::from_value(meta["summary"].clone())
            .map_err(|_| anyhow!("缺少账号交接摘要"))?;
        ensure!(
            summary.metadata() == *meta
                && summary.ready <= summary.api_keys
                && summary.reauthorize == summary.api_keys
                && summary.native.checked_add(summary.api_keys) == Some(summary.accounts)
                && summary.grants <= summary.api_keys.saturating_mul(128)
                && summary
                    .accounts
                    .checked_add(summary.retired)
                    .and_then(|n| n.checked_add(summary.assignments))
                    .is_some_and(|n| page["total"] == n),
            "账号交接摘要不完整"
        );
    }
    // SDK validates envelope types, digests, cursor and row count.
    let rows = page["rows"].as_array().context("账号交接行无效")?;
    parse(rows, role)?;
    Ok(page)
}
