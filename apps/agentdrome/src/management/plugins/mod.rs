//! ProcessV1 installation, lifecycle, suites, grants and routing are independent
//! management operations. An installation never carries a grant or a binding.
mod diagnostics;
#[cfg(target_os = "linux")]
mod packages;
#[cfg(target_os = "linux")]
mod pages;
mod programs;
#[cfg(test)]
mod tests;
mod uploads;
pub(super) use uploads::Upload;
pub use uploads::{Uploads, upload_chunk};

use super::{contract::*, denied, invalid, storage};
use agentdrome_contracts::{Binding, BindingScope, Effect, Invoke, Outcome, valid_id};
use agentdrome_core::WebChange;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct Plugins;

const fn privileged(id: &'static str, title: &'static str, permission: &'static str) -> Action {
    Action::new(id, title, permission, Risk::Privileged)
}

static ACTIONS: &[Action] = &[
    Action::new(
        "plugins.list",
        "插件、绑定与套件",
        "plugins.read",
        Risk::Read,
    ),
    Action::new(
        "plugins.resolve",
        "能力解析与依赖关系",
        "plugins.read",
        Risk::Read,
    ),
    Action::new(
        "plugins.catalog",
        "目标受信目录",
        "plugins.read",
        Risk::Read,
    ),
    Action::new(
        "plugins.doctor",
        "检查插件与依赖",
        "plugins.read",
        Risk::Read,
    ),
    Action::new(
        "plugins.filters",
        "过滤阶段授权状态",
        "plugins.filters",
        Risk::Read,
    )
    .application(),
    privileged("plugins.upload", "暂存单文件插件", "plugins.upload"),
    #[cfg(target_os = "linux")]
    privileged("plugins.retry", "重试暂停的脚本组件", "plugins.retry"),
    #[cfg(target_os = "linux")]
    Action::new(
        "plugins.pages",
        "列出已就绪的插件入口",
        "plugins.pages",
        Risk::Read,
    ),
    #[cfg(target_os = "linux")]
    Action::new(
        "plugins.page",
        "查看已核验的插件页面",
        "plugins.pages",
        Risk::Read,
    ),
    #[cfg(target_os = "linux")]
    Action::new(
        "plugins.page_read",
        "读取插件页面公开能力",
        "plugins.pages",
        Risk::Read,
    ),
    #[cfg(target_os = "linux")]
    privileged(
        "plugins.page_write",
        "预演并执行插件页面变更",
        "plugins.page_write",
    ),
    #[cfg(target_os = "linux")]
    Action::new(
        "plugins.packages",
        "目录包与目标暂存目录",
        "plugins.read",
        Risk::Read,
    ),
    #[cfg(target_os = "linux")]
    Action::new(
        "plugins.package_info",
        "静态核对目录包",
        "plugins.read",
        Risk::Read,
    ),
    #[cfg(target_os = "linux")]
    privileged("plugins.package_upload", "暂存目录包", "plugins.upload"),
    #[cfg(target_os = "linux")]
    privileged(
        "plugins.package_install",
        "信任组件并安装目录包",
        "plugins.package_install",
    ),
    #[cfg(target_os = "linux")]
    privileged(
        "plugins.package_upgrade",
        "信任组件并更新目录包",
        "plugins.package_upgrade",
    ),
    #[cfg(target_os = "linux")]
    privileged(
        "plugins.package_rollback",
        "信任组件并回退目录包",
        "plugins.package_rollback",
    ),
    #[cfg(target_os = "linux")]
    privileged(
        "plugins.package_uninstall",
        "卸载目录包并保留数据",
        "plugins.package_uninstall",
    ),
    privileged(
        "plugins.discover",
        "信任程序并执行 v1 声明查询",
        "plugins.execute",
    ),
    privileged("plugins.discard", "删除自己的暂存文件", "plugins.upload"),
    privileged("plugins.install", "登记停用的插件", "plugins.install"),
    privileged("plugins.upgrade", "更新插件程序", "plugins.upgrade"),
    privileged("plugins.rollback", "回退插件程序", "plugins.rollback"),
    privileged(
        "plugins.uninstall",
        "注销插件并保留数据",
        "plugins.uninstall",
    ),
    privileged("plugins.suite", "管理插件套件", "plugins.suite"),
    privileged("plugins.enable", "启用插件", "plugins.lifecycle"),
    privileged("plugins.disable", "停用插件", "plugins.lifecycle"),
    privileged(
        "plugins.authorize",
        "核准或撤回单项依赖",
        "plugins.authorize",
    ),
    privileged("plugins.bind", "绑定指定实例的实现", "plugins.bind").scoped(),
    privileged("plugins.unbind", "解除指定实例的绑定", "plugins.bind").scoped(),
    privileged(
        "plugins.bind_application",
        "绑定整应用的实现",
        "plugins.bind",
    )
    .application(),
    privileged(
        "plugins.unbind_application",
        "解除整应用的绑定",
        "plugins.bind",
    )
    .application(),
    privileged("plugins.global_bind", "变更全局绑定", "plugins.global"),
    privileged("plugins.global_unbind", "解除全局绑定", "plugins.global"),
    privileged(
        "plugins.content",
        "核准或撤回单阶段正文访问",
        "plugins.content",
    )
    .application(),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginId {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dependency {
    id: String,
    capability: String,
    allow: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Suite {
    id: String,
    action: String,
    #[serde(default)]
    include: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    app: String,
    #[serde(default = "default_instance")]
    instance: String,
}

fn default_instance() -> String {
    "default".into()
}

fn filter_target(ctx: &Context<'_>, target: &Target) -> Outcome<()> {
    if !matches!(target.app.as_str(), "agy" | "codex")
        || target.app != ctx.scope.app
        || target.instance != "default"
        || ctx.scope.instance != "default"
    {
        return Err(invalid());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    app: String,
    #[serde(default = "default_instance")]
    instance: String,
    stage: String,
    id: String,
    digest: String,
    allow: bool,
}

fn change(ctx: &Context<'_>, input: Value) -> Outcome<WebChange> {
    Ok(match ctx.action.id {
        "plugins.enable" | "plugins.disable" => WebChange::Enabled {
            id: decode::<PluginId>(input)?.id,
            enabled: ctx.action.id == "plugins.enable",
        },
        "plugins.uninstall" => WebChange::Uninstall {
            id: decode::<PluginId>(input)?.id,
        },
        "plugins.suite" => {
            let Suite {
                id,
                action,
                include,
            } = decode(input)?;
            WebChange::Suite {
                id,
                action,
                include,
            }
        }
        "plugins.authorize" => {
            let Dependency {
                id,
                capability,
                allow,
            } = decode(input)?;
            WebChange::Dependency {
                id,
                capability,
                allow,
            }
        }
        "plugins.bind"
        | "plugins.unbind"
        | "plugins.bind_application"
        | "plugins.unbind_application"
        | "plugins.global_bind"
        | "plugins.global_unbind" => {
            let mut target: Binding = decode(input)?;
            let scope = if ctx.action.app_scoped {
                BindingScope::Application
            } else if ctx.action.scoped {
                BindingScope::Target
            } else {
                BindingScope::Global
            };
            if scope != BindingScope::Global && target.instance.is_empty() {
                target.instance = default_instance();
            }
            let matches = if ctx.action.id == "plugins.global_unbind" {
                // Only a global delegate may remove a historical wildcard.
                target.app.is_empty() || target.instance.is_empty()
            } else {
                target.app == ctx.scope.app && target.instance == ctx.scope.instance
            };
            if !matches || !valid_id(&target.capability) || !valid_id(&target.plugin) {
                return Err(denied());
            }
            WebChange::Binding {
                target,
                scope,
                remove: matches!(
                    ctx.action.id,
                    "plugins.unbind" | "plugins.unbind_application" | "plugins.global_unbind"
                ),
            }
        }
        _ => return Err(invalid()),
    })
}

async fn transaction(ctx: &Context<'_>, input: Value, approved: Option<&Value>) -> Outcome<Value> {
    let core = &ctx.app.core;
    let admit = || {
        if approved.is_some() {
            ctx.check()
        } else {
            Ok(())
        }
    };
    match ctx.action.id {
        #[cfg(target_os = "linux")]
        "plugins.retry" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Retry {
                id: String,
                generation: u64,
            }
            let Retry { id, generation } = decode(input)?;
            let plan = crate::host::retry::plan(core, &id, Some(generation))?;
            match approved {
                None => Ok(plan),
                Some(guard) if guard == &plan => {
                    crate::host::retry::apply(core, guard, admit).await
                }
                Some(_) => Err(changed()),
            }
        }
        "plugins.rollback" => {
            core.web_rollback(&decode::<PluginId>(input)?.id, approved, admit)
                .await
        }
        "plugins.content" => {
            let Filter {
                app,
                instance,
                stage,
                id,
                digest,
                allow,
            } = decode(input)?;
            filter_target(ctx, &Target { app, instance })?;
            if !matches!(stage.as_str(), "request" | "privacy" | "event") || !valid_id(&id) {
                return Err(invalid());
            }
            let generation = match approved {
                Some(report) => report["registry_generation"].as_u64().ok_or_else(changed)?,
                None => core.generation().await,
            };
            let pin = if allow {
                let selector =
                    Invoke::new(format!("gateway.filter.{stage}"), Value::Null).app(&ctx.scope.app);
                Some(
                    core.verify_web_binding(&selector, &id, &digest, generation)
                        .await?,
                )
            } else {
                None
            };
            let req = Invoke::new(
                "proxy.filter",
                json!({"stage":stage,"id":id,"digest":digest,"allow":allow}),
            )
            .app(&ctx.scope.app);
            if let Some(approved) = approved {
                let mut report = approved.clone();
                report
                    .as_object_mut()
                    .ok_or_else(changed)?
                    .remove("registry_generation");
                core.builtin_apply(&req, "proxy", generation, Effect::Write, &report, || {
                    if let Some(verify) = pin {
                        verify()?;
                    }
                    ctx.check()
                })
                .await
            } else {
                let mut report = core
                    .builtin_preview(&req, "proxy", generation, Effect::Write)
                    .await?;
                report["registry_generation"] = json!(generation);
                Ok(report)
            }
        }
        _ => core.web_change(change(ctx, input)?, approved, admit).await,
    }
}

fn program_action(action: &str) -> bool {
    matches!(
        action,
        "plugins.upload"
            | "plugins.discover"
            | "plugins.discard"
            | "plugins.install"
            | "plugins.upgrade"
    )
}

#[async_trait]
impl Module for Plugins {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        match ctx.action.id {
            #[cfg(target_os = "linux")]
            "plugins.pages" | "plugins.page" | "plugins.page_read" => {
                pages::query(ctx, input).await
            }
            #[cfg(target_os = "linux")]
            "plugins.packages" | "plugins.package_info" => packages::query(ctx, input).await,
            "plugins.list" => {
                empty(&input)?;
                let uploads = &ctx.app.management.uploads;
                let mut inventory = ctx.app.core.web_plugins().await;
                let mut pending = uploads.list(ctx)?;
                for entry in &mut pending {
                    if entry["inspected"] == true
                        && let Ok((_, program)) = uploads.inspected(
                            ctx,
                            decode(entry["id"].clone())?,
                            entry["sha256"].as_str().ok_or_else(invalid)?,
                        )
                        && let Ok(report) = ctx.app.core.web_program_plan(&program).await
                    {
                        entry["program"] = report;
                    }
                }
                inventory["pending"] = json!(pending);
                Ok(inventory)
            }
            "plugins.catalog" => {
                empty(&input)?;
                Ok(programs::catalog(ctx))
            }
            "plugins.resolve" => ctx.app.core.explain_resolution(input).await,
            "plugins.doctor" => {
                empty(&input)?;
                Ok(diagnostics::report(ctx.app.core.diagnose().await?))
            }
            "plugins.filters" => {
                filter_target(ctx, &decode(input)?)?;
                let req = Invoke::new("proxy.filters", json!({})).app(&ctx.scope.app);
                ctx.app
                    .core
                    .builtin_query(&req, "proxy", ctx.app.core.generation().await)
                    .await
            }
            _ => Err(invalid()),
        }
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        #[cfg(target_os = "linux")]
        if ctx.action.id == "plugins.page_write" {
            return pages::preview(ctx, input).await;
        }
        #[cfg(target_os = "linux")]
        if ctx.action.id.starts_with("plugins.package_") {
            return packages::preview(ctx, input).await;
        }
        if program_action(ctx.action.id) {
            return programs::preview(ctx, input).await;
        }
        let guard = transaction(ctx, input, None).await?;
        let mut review = guard.clone();
        let warning = match ctx.action.id {
            #[cfg(target_os = "linux")]
            "plugins.retry" => {
                review = crate::host::retry::review(review);
                "仅重新加载此组件仍获授权的服务。不会重放中断的调用、写入或计费请求。"
            }
            "plugins.content" if guard["allow"] == false => {
                "撤回该阶段的正文访问并使旧会话失效。其他阶段和供应商设置保留。"
            }
            "plugins.content" if guard["stage"] == "event" => {
                "该程序可读取和修改完整流式响应事件，包含回复与工具调用。已提交的请求可能计费。旧会话将失效。"
            }
            "plugins.content" => {
                "该程序可读取和修改发往上游的完整请求，包括消息和工具参数。旧会话将失效。"
            }
            "plugins.authorize" if guard["allow"] == true => {
                "仅授予此摘要的插件一项回调权限，适用于该插件已声明的应用和实例。不会绑定实现或授予过滤阶段的正文访问。"
            }
            "plugins.authorize" => "撤回后，该插件不再具有这项私有回调权限。其余授权保持不变。",
            "plugins.rollback" => {
                "回退保留启用状态、绑定和数据，旧版程序的历史授权不会恢复。需要重新核准私有能力。"
            }
            "plugins.suite" => "仅调整套件成员。保留已绑定实现、共享组件和数据，不新增授权。",
            "plugins.uninstall" => {
                "注销停用且未绑定的外部插件并清除其授权。程序文件和私有数据保留。"
            }
            "plugins.enable" => {
                "启用会允许后续操作执行该程序，无显式绑定的能力可能改为由它提供。不会新增授权。"
            }
            "plugins.disable" => "依赖此实现的目标可能暂停工作。绑定、数据和已有授权保留。",
            "plugins.bind_application" | "plugins.unbind_application" => {
                "影响所选应用的全部实例。成组能力一并调整，不迁移数据或授予权限。处理器变化后须重新核准正文访问。"
            }
            _ => "仅调整列出的绑定，不迁移数据或授予权限。处理器变化后须重新核准正文访问。",
        };
        review["warning"] = json!(warning);
        // Only expose the aggregate result of the trusted binding checker.
        if let Some(check) = guard.get("review") {
            review["review"] =
                json!({"safe":check["safe"],"records":check["records"],"digest":check["digest"]});
        }
        Ok(Plan::new(review, guard))
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        #[cfg(target_os = "linux")]
        if ctx.action.id == "plugins.page_write" {
            return pages::apply(ctx, input, plan).await;
        }
        #[cfg(target_os = "linux")]
        if ctx.action.id.starts_with("plugins.package_") {
            return packages::apply(ctx, input, plan).await;
        }
        if program_action(ctx.action.id) {
            return programs::apply(ctx, input, plan).await;
        }
        ctx.check()?;
        let result = transaction(ctx, input, Some(&plan.guard)).await?;
        if ctx.action.id == "plugins.retry" {
            return Ok(result);
        }
        Ok(plan.review)
    }
}
