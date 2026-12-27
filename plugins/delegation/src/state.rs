use crate::demo::{Event, Fixture, ISSUER, MAX_TTL, MIN_TTL, PROFILE, SUBJECT, USAGE};
use agentdrome_delegation::{Decision, Grant, Policy, Provider, Revocation};
use agentdrome_plugin_sdk::{Call, Phase};
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Lease {
    policy: Policy,
    grant: Grant,
    // Some always means revoked locally, even if the issuer is unreachable.
    revocation: Option<Revocation>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub audience: String,
    pub revision: u64,
    last_change: i64,
    lease: Option<Lease>,
    provider: Fixture,
}

#[derive(Deserialize)]
#[serde(tag = "capability", content = "input", deny_unknown_fields)]
enum Change {
    #[serde(rename = "delegation.issue")]
    Issue {
        revision: u64,
        scope: String,
        ttl_seconds: u32,
    },
    #[serde(rename = "delegation.exercise")]
    Exercise { revision: u64, scope: String },
    #[serde(rename = "delegation.simulate")]
    Simulate { revision: u64, event: Event },
    #[serde(rename = "delegation.revoke")]
    Revoke { revision: u64 },
}

impl Change {
    fn revision(&self) -> u64 {
        match self {
            Self::Issue { revision, .. }
            | Self::Exercise { revision, .. }
            | Self::Simulate { revision, .. }
            | Self::Revoke { revision } => *revision,
        }
    }
}

fn reason(decision: Decision) -> &'static str {
    match decision {
        Decision::Active => "模拟授权已核实，仅允许在本机读取所选演练数据。",
        Decision::Absent => "还没有演练授权。",
        Decision::InvalidGrant => "授权信息不一致，请先撤销。",
        Decision::WrongAudience => "当前节点不在授权范围内。",
        Decision::WrongScope => "本次试用超出授权范围。",
        Decision::NotYetValid => "尚未到授权起始时间。",
        Decision::Expired => "演练授权已到期，需重新申请。",
        Decision::Revoked => "本次授权已撤销。",
        Decision::Unverified => "暂时无法核实演练授权，已暂停使用。",
        Decision::ClockRollback => "系统时间早于上次操作，暂时停止使用。",
    }
}

impl State {
    pub fn new(audience: &str) -> Self {
        Self {
            audience: audience.into(),
            revision: 0,
            last_change: 0,
            lease: None,
            provider: Fixture::default(),
        }
    }

    fn revocation(&self) -> Option<Revocation> {
        self.lease.as_ref().and_then(|l| l.revocation)
    }

    fn verify(&self, scope: Option<&str>, now: i64) -> Decision {
        let Some(lease) = &self.lease else {
            return Decision::Absent;
        };
        if lease.revocation.is_some() {
            return Decision::Revoked;
        }
        if now < self.last_change {
            return Decision::ClockRollback;
        }
        if lease.policy.issuer != ISSUER
            || lease.policy.subject != SUBJECT
            || !matches!(lease.policy.scope.as_str(), PROFILE | USAGE)
            || !(MIN_TTL..=MAX_TTL).contains(&lease.policy.ttl_seconds)
        {
            return Decision::InvalidGrant;
        }
        lease.policy.authorize(
            &self.provider,
            &lease.grant,
            &self.audience,
            scope.unwrap_or(&lease.policy.scope),
            now,
        )
    }

    pub fn status(&self, now: i64) -> Value {
        let state = self.verify(None, now);
        let message = if self.revocation() == Some(Revocation::Unconfirmed) {
            "本机已停用。模拟提供方尚未确认撤销，重连后请再次提交撤销。"
        } else {
            reason(state)
        };
        json!({
            "demo":true, "issuer":ISSUER, "subject":SUBJECT, "audience":self.audience,
            "revision":self.revision,"online":self.provider.online(),
            "clock_skew":now < self.last_change,
            "grant":self.lease.as_ref().map(|l| &l.grant),
            "state":state, "message":message, "revocation":self.revocation()
        })
    }

    /// Repeat the preview inside the write transaction. No adapter mutation,
    /// sample output or audit insert is permitted before an exact confirmation.
    pub fn change(&mut self, call: &Call, now: i64) -> Result<Value> {
        let input = json!({"capability":call.capability,"input":call.input});
        let change: Change = serde_json::from_value(input.clone()).context("无效的演练参数")?;
        ensure!(
            change.revision() == self.revision && self.revision < crate::MAX_REVISION,
            "演练版本已变化，请重新查询委托状态"
        );
        let mut plan = json!({
            "demo":true, "current":self.status(now), "request":input,"next_revision":self.revision+1
        });
        match &change {
            Change::Issue {
                scope, ttl_seconds, ..
            } => {
                ensure!(
                    matches!(scope.as_str(), PROFILE | USAGE)
                        && (MIN_TTL..=MAX_TTL).contains(ttl_seconds),
                    "范围或期限错误"
                );
                ensure!(
                    self.provider.online()
                        && now >= self.last_change
                        && self.revocation() != Some(Revocation::Unconfirmed)
                        && matches!(
                            self.verify(None, now),
                            Decision::Absent | Decision::Revoked | Decision::Expired
                        ),
                    "请检查模拟提供方连接、系统时间，并先完成现有授权的撤销"
                );
            }
            Change::Exercise { scope, .. } => {
                ensure!(matches!(scope.as_str(), PROFILE | USAGE), "未知演练范围");
                let decision = self.verify(Some(scope), now);
                plan["decision"] = json!(decision);
                plan["message"] = json!(reason(decision));
            }
            Change::Simulate { event, .. } => {
                self.provider.clone().simulate(*event)?;
            }
            Change::Revoke { .. } => {
                ensure!(
                    self.lease.is_some() && self.revocation() != Some(Revocation::Confirmed),
                    "没有待撤销的授权"
                );
                ensure!(
                    self.revocation().is_none() || self.provider.online(),
                    "已在本机停用，请在重连后确认提供方撤销"
                );
                plan["local_stop"] = json!(true);
                plan["provider_available"] = json!(self.provider.online());
            }
        }
        if call.phase == Phase::Preview {
            return Ok(plan);
        }
        ensure!(
            call.phase == Phase::Apply && call.preview.as_ref() == Some(&plan),
            "请重新核对演练预览"
        );

        let mut sample = None;
        let mut decision = None;
        match change {
            Change::Issue {
                scope, ttl_seconds, ..
            } => {
                let policy = Policy {
                    issuer: ISSUER.into(),
                    subject: SUBJECT.into(),
                    audience: self.audience.clone(),
                    scope,
                    ttl_seconds,
                };
                let grant = self.provider.issue(&policy, now)?;
                ensure!(
                    grant.issued_at == now
                        && policy.authorize(
                            &self.provider,
                            &grant,
                            &self.audience,
                            &policy.scope,
                            now
                        ) == Decision::Active,
                    "未能核实演练授权"
                );
                self.lease = Some(Lease {
                    policy,
                    grant,
                    revocation: None,
                });
            }
            Change::Exercise { scope, .. } => {
                let result = self.verify(Some(&scope), now);
                ensure!(json!(result) == plan["decision"], "委托状态已变化");
                if result == Decision::Active {
                    sample = Some(match scope.as_str() {
                        PROFILE => json!({"name":"演练用户"}),
                        USAGE => json!({"requests":3}),
                        _ => unreachable!(),
                    });
                }
                decision = Some(result);
            }
            Change::Simulate { event, .. } => self.provider.simulate(event)?,
            Change::Revoke { .. } => {
                let lease = self.lease.as_mut().context("没有演练授权")?;
                lease.revocation = Some(self.provider.revoke(&lease.grant.reference));
            }
        }
        self.revision += 1;
        self.last_change = self.last_change.max(now);
        let mut result = self.status(now);
        if let Some(decision) = decision {
            result["decision"] = json!(decision);
            result["allowed"] = json!(decision == Decision::Active);
            if self.revocation() != Some(Revocation::Unconfirmed) {
                result["message"] = json!(reason(decision));
            }
            result["sample"] = json!(sample);
        }
        Ok(result)
    }
}
