//! Display semantics of the local cc-switch Telemetry model_rules.rs.
//! SQL generation, price multipliers and billing lookups stay out of this plugin.
use agentdrome_metrics::text;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum View {
    Exact,
    Base,
    Series,
    Family,
    Custom,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Kind {
    StripEffort,
    StripSuffix,
    KeepSegments,
    Exact,
    Prefix,
    Glob,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Rule {
    kind: Kind,
    app_type: Option<String>,
    #[serde(default)]
    pattern: String,
    #[serde(default)]
    target: String,
}

impl View {
    pub(super) fn pipeline(self, custom: Vec<Rule>) -> Result<Vec<Rule>> {
        ensure!(
            custom.is_empty() == (self != Self::Custom) && custom.len() <= 64,
            "自定义视图需要 1 至 64 条规则，其他视图不能传入规则"
        );
        let built_in = |kind, pattern: &str| Rule {
            kind,
            app_type: None,
            pattern: pattern.into(),
            target: String::new(),
        };
        let strip = built_in(Kind::StripEffort, "");
        let steps = match self {
            Self::Exact => vec![],
            Self::Base => vec![strip],
            Self::Series => vec![strip, built_in(Kind::KeepSegments, "2")],
            Self::Family => vec![built_in(Kind::KeepSegments, "1")],
            Self::Custom => custom,
        };
        for rule in &steps {
            if let Some(app) = &rule.app_type {
                text(app)?
            }
            match rule.kind {
                Kind::StripEffort => ensure!(
                    rule.pattern.is_empty() && rule.target.is_empty(),
                    "stripEffort 不接受模式或目标"
                ),
                Kind::StripSuffix => {
                    text(&rule.pattern)?;
                    ensure!(
                        rule.target.is_empty()
                            && rule.pattern.split(',').all(|s| !s.trim().is_empty()),
                        "请指定非空后缀"
                    );
                }
                Kind::KeepSegments => ensure!(
                    rule.target.is_empty()
                        && rule
                            .pattern
                            .parse::<usize>()
                            .is_ok_and(|n| (1..=256).contains(&n)),
                    "keepSegments 需要 1 至 256 的整数文本"
                ),
                Kind::Exact | Kind::Prefix | Kind::Glob => {
                    text(&rule.pattern)?;
                    text(&rule.target)?;
                }
            }
        }
        Ok(steps)
    }
}

fn strip_effort(model: &str) -> &str {
    if let Some((base, suffix)) = model.rsplit_once('-')
        && !base.is_empty()
        && matches!(
            suffix.to_ascii_lowercase().as_str(),
            "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra" | "thinking"
        )
    {
        base
    } else {
        model
    }
}

fn strip_suffix<'a>(model: &'a str, patterns: &str) -> &'a str {
    for suffix in patterns.split(',').map(str::trim) {
        if let Some(index) = model.len().checked_sub(suffix.len())
            && index > 0
            && let Some((head, last)) = model.split_at_checked(index)
            && last.eq_ignore_ascii_case(suffix)
        {
            return head;
        }
    }
    model
}

// A star stores one restart point. '?' consumes one Unicode scalar. Bracket
// expressions and regex escapes have no special meaning in these rules.
fn glob(pattern: &str, model: &str) -> bool {
    let pattern: Vec<_> = pattern.chars().collect();
    let model: Vec<_> = model.chars().collect();
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < model.len() {
        match pattern.get(i) {
            Some('*') => {
                i += 1;
                star = Some((i, j));
            }
            Some(c) if *c == '?' || *c == model[j] => {
                i += 1;
                j += 1;
            }
            _ => match star {
                Some((p, t)) => {
                    i = p;
                    j = t + 1;
                    star = Some((p, j));
                }
                None => return false,
            },
        }
    }
    pattern[i..].iter().all(|c| *c == '*')
}

pub(super) fn project(steps: &[Rule], app: &str, model: &str) -> String {
    let mut current = model;
    for rule in steps {
        if rule.app_type.as_deref().is_some_and(|a| a != app) {
            continue;
        }
        let p = &rule.pattern;
        let matched = match rule.kind {
            Kind::StripEffort => {
                current = strip_effort(current);
                false
            }
            Kind::StripSuffix => {
                current = strip_suffix(current, p);
                false
            }
            Kind::KeepSegments => {
                let n = p.parse::<usize>().expect("validated segment count");
                if let Some((at, _)) = current.match_indices('-').nth(n - 1)
                    && at > 0
                {
                    current = &current[..at];
                }
                false
            }
            Kind::Exact => current == p,
            Kind::Prefix => {
                current == p
                    || current
                        .strip_prefix(p)
                        .is_some_and(|tail| tail.starts_with('-'))
            }
            Kind::Glob => glob(p, current),
        };
        if matched {
            return rule.target.clone();
        }
    }
    current.to_owned()
}
