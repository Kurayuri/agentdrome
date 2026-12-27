//! Installation changes only the next managed Hub launch. Checking a release,
//! publishing it and rolling back are distinct, separately confirmed operations.
mod artifact;
mod feed;
mod state;

use super::{Hub, install};
use agentdrome_plugin_sdk::{Call, Capability, Effect, Manifest, Phase, Visibility};
use anyhow::{Context, Result, ensure};
use feed::{Candidate, Official, Source};
use serde_json::{Value, json};
pub(super) use state::folder_version;
use state::{Pin, Selection};
use std::time::{Duration, Instant};

fn output_schema() -> Value {
    let artifact = json!({
        "version":{"title":"版本"}, "size":{"title":"文件大小（字节）"},
        "arch":{"title":"架构"}, "build":{"title":"构建编号"},
        "generation":{"title":"存储对象版本"}, "crc32c":{"title":"CRC32C"}
    });
    let selected = json!({
        "source":{"title":"来源"}, "version":{"title":"版本"},
        "sha256":{"title":"本机 SHA-256"}, "size":{"title":"文件大小（字节）"},
        "receipt":{"title":"发行包元数据","properties":artifact}
    });
    json!({"type":"object","required":["app","instance","network","restarts"],"properties":{
        "architecture":{"title":"本机架构"},"network":{"title":"访问官方发布源"},
        "restarts":{"title":"重启进程"},"vendor_signature":{"title":"有厂商签名"},
        "candidate":{"title":"稳定版候选","properties":artifact},
        "selected":{"title":"下次启动选择","properties":selected},
        "previous":{"title":"上一份启动选择","properties":selected},
        "rollback_available":{"title":"可回退"},"pinned":{"title":"已固定版本"},
        "integrity":{"title":"校验状态"},
        "running":{"title":"当前运行进程","properties":{"start_ticks":{"title":"启动时钟刻度"}}}
    }})
}

pub(crate) fn capabilities(mut manifest: Manifest) -> Manifest {
    for (id, title, effect, help) in [
        (
            "hub.check",
            "检查 Hub 稳定版",
            Effect::Refresh,
            "确认后访问固定的官方发布源并缓存候选版本。不会下载程序或重启。",
        ),
        (
            "hub.verify",
            "核验 Hub 安装",
            Effect::Read,
            "只读检查本机已选程序和可回退版本，不访问发布源。",
        ),
        (
            "hub.install",
            "安装或升级 Hub",
            Effect::Write,
            "确认后复查稳定版、下载并校验程序，只改变下次受管启动选择。发行包未附厂商签名。",
        ),
        (
            "hub.rollback",
            "回退 Hub 版本",
            Effect::Write,
            "校验上一份程序并恢复下次受管启动选择。保留其他安装和当前进程。",
        ),
    ] {
        manifest = manifest.capability(
            Capability::new(id, title, effect)
                .description(help)
                .resource("runtime")
                .visibility(Visibility::Local)
                .input(json!({"type":"object","properties":{},"additionalProperties":false}))
                .output(output_schema()),
        );
    }
    manifest
}

impl Hub {
    pub(super) fn selected(&self, verify: bool) -> Result<Option<install::Release>> {
        state::selected(self, verify).context("无法核实已选 Hub 程序，请检查安装或回退版本")
    }

    pub(super) fn launch_receipt(&self) -> Result<Value> {
        let (current, _, _) = state::current(self, false).context("无法核实下次启动的 Hub 程序")?;
        current.context("尚未安装 Hub")?.describe()
    }
}

struct Plan {
    current: Option<Pin>,
    candidate: Option<Candidate>,
    previous: Option<Pin>,
    view: Value,
}

fn inspect(hub: &Hub, action: &str) -> Result<Plan> {
    let (current, previous, pinned) = state::current(hub, action == "hub.install")
        .context("无法核实本机版本，请检查 Hub 目录和程序的所有者及写权限")?;
    let (candidate, invalid_candidate) = match action {
        "hub.rollback" => (None, false),
        "hub.verify" => match state::candidate(hub) {
            Ok(candidate) => (candidate, false),
            Err(_) => (None, true),
        },
        _ => (
            state::candidate(hub).context("候选版本无效，请重新检查稳定版")?,
            false,
        ),
    };
    let current_ok = !pinned || current.as_ref().is_some_and(|p| p.sha_matches(&hub.root));
    let previous_ok = previous.as_ref().is_some_and(|p| p.sha_matches(&hub.root));
    let running = hub
        .discover()
        .context("无法核实 SSH Hub 运行进程，请先检查实例状态")?
        .map(|r| json!({"pid":r.process.pid,"start_ticks":r.process.start}));
    let status = if !current_ok {
        "failed"
    } else if current.is_none() {
        "unavailable"
    } else {
        "ok"
    };
    let mut view = json!({
        "app":"agy","instance":"default","status":status,"network":false,"restarts":false,
        "vendor_signature":false,"running":running,"pinned":pinned,
        "selected":current.as_ref().map(Pin::describe).transpose()?,
        "previous":previous.as_ref().map(Pin::describe).transpose()?,
        "rollback_available":previous_ok,
        "integrity":if !current_ok{"changed"}else if pinned{"verified"}
            else if current.is_some(){"untracked"}else{"missing"}
    });
    match action {
        "hub.verify" => {
            view["candidate"] = json!(candidate);
            view["message"] = if invalid_candidate {
                json!("已核验本机启动选择。候选版本缓存无效，安装前需重新检查稳定版。")
            } else {
                json!("核验本机程序与留存的 SHA-256。首次接管的本机程序只记录基线，没有厂商签名。")
            };
        }
        "hub.install" => {
            let desired = candidate.as_ref().context("请先确认执行检查稳定版")?;
            ensure!(current_ok, "已选程序与安装记录不符，请先核验或回退");
            if let Some(prior) = &current {
                ensure!(
                    desired
                        .validate()?
                        .cmp_precedence(&prior.version()?)
                        .is_ge(),
                    "稳定版低于当前选择，请先检查版本"
                );
            }
            let same = current.as_ref().and_then(|p| p.receipt.as_ref()) == Some(desired);
            view["status"] = json!("ok");
            view["network"] = json!(!same);
            view["changed"] = json!(!same);
            view["candidate"] = json!(desired);
            view["message"] = if same {
                json!("当前已选择该发行包，无需重复下载。")
            } else {
                json!(
                    "将复查官方发布列表和对象版本，检查大小、CRC32C 和 ELF 架构，记录本机 SHA-256。发行包未附厂商签名。仅改变下次受管启动，不重启服务。"
                )
            };
        }
        "hub.rollback" => {
            ensure!(previous_ok, "没有可核验的上一版本");
            view["status"] = json!("ok");
            view["changed"] = json!(true);
            view["message"] =
                json!("将恢复上一次受管启动选择。保留其他程序，当前 SSH Hub 继续运行。");
        }
        _ => anyhow::bail!("unsupported release action"),
    }
    Ok(Plan {
        current,
        candidate,
        previous,
        view,
    })
}

fn check(hub: &Hub, call: &Call, source: &impl Source) -> Result<Value> {
    let mut view = json!({"app":"agy","instance":"default","network":true,"restarts":false,
      "architecture":feed::arch()?,"vendor_signature":false,
      "message":"仅访问 Antigravity 官方发布列表和存储对象元数据。把稳定版候选保存到本机，安装需另行确认。"});
    if call.phase == Phase::Preview {
        return Ok(view);
    }
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(&view),
        "请重新预览稳定版检查"
    );
    let candidate = feed::latest(source).context("无法获取可核验的稳定版信息，未更新本机候选")?;
    state::cache(hub, &candidate).context("无法保存候选版本")?;
    view["candidate"] = json!(candidate);
    view["status"] = json!("ok");
    view["message"] = json!("已保存稳定版候选。可单独预览安装，运行进程保持不变。");
    Ok(view)
}

fn apply(
    hub: &Hub,
    call: &Call,
    source: &impl Source,
    plan: Plan,
    started: Instant,
) -> Result<Value> {
    ensure!(
        call.phase == Phase::Apply && call.preview.as_ref() == Some(&plan.view),
        "版本或运行状态已变化，请重新预览"
    );
    if plan.view["changed"] == false {
        return Ok(plan.view);
    }
    let install = call.capability == "hub.install";
    let staged = if install {
        let candidate = plan.candidate.as_ref().context("请重新检查稳定版")?;
        let live = feed::latest(source).context("稳定版信息复核失败，未安装")?;
        ensure!(candidate == &live, "稳定版信息已变化，请重新检查并预览");
        Some(
            artifact::Stage::download(&hub.root, &live, source)
                .context("下载或校验失败，未变更启动选择。请检查网络、空间和程序架构")?,
        )
    } else {
        None
    };
    // Recheck the exact preview under the native lock, after any slow network
    // I/O. An interrupted publication can leave only an unselected artifact.
    // Reserve time to release the native lock before the 90s host deadline.
    ensure!(
        started.elapsed() < Duration::from_secs(70),
        "核验时间过长，未变更启动选择，请稍后重试"
    );
    artifact::directory(&hub.root, false).context("Hub 目录不可用")?;
    let _lock = install::InstallLock::acquire(&hub.root).context("Hub 安装锁不可用，请稍后重试")?;
    let again = inspect(hub, &call.capability)?;
    ensure!(
        again.view == plan.view,
        "下载期间版本或运行状态已改变，请重新预览"
    );
    let current = if let Some(staged) = staged {
        let candidate = plan.candidate.context("稳定版信息丢失")?;
        let sha256 = staged.sha256.clone();
        staged
            .publish(&hub.root, &candidate.directory())
            .context("无法发布已核验的程序，保留现有安装和选择")?;
        Pin::downloaded(candidate, sha256)
    } else {
        plan.previous.context("没有可回退版本")?
    };
    let next = Selection {
        current,
        previous: plan.current,
    };
    next.save(hub)
        .context("保存启动选择失败，请检查本机版本后再操作")?;
    Ok(
        json!({"app":"agy","instance":"default","status":"ok","changed":true,
        "network":install,"restarts":false,"vendor_signature":false,
        "selected":next.current.describe()?,"previous":next.previous.map(|p|p.describe()).transpose()?,
        "message":"已更新下次受管启动选择。未重启当前进程，使用新版本前请单独确认启动或重启。"}),
    )
}

fn run(hub: &Hub, call: &Call, source: &impl Source) -> Result<Value> {
    let started = Instant::now();
    ensure!(
        call.app == "agy" && call.instance == "default" && call.input == json!({}),
        "仅支持本机默认 SSH Hub，不接受自定义来源或路径"
    );
    if call.capability == "hub.check" {
        return check(hub, call, source);
    }
    let plan = inspect(hub, &call.capability)?;
    if call.capability == "hub.verify" {
        ensure!(call.phase == Phase::Query, "invalid verification mode");
        return Ok(plan.view);
    }
    if call.phase == Phase::Preview {
        return Ok(plan.view);
    }
    apply(hub, call, source, plan, started)
}

pub(crate) fn handle(call: &Call) -> Result<Value> {
    run(&Hub::local()?, call, &Official)
}

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests;
