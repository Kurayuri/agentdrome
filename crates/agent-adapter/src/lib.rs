//! Contracts shared by native agent plugins. Only Linux has a native runtime
//! backend. Other builds publish a diagnostic without control capabilities.
#[cfg(target_os = "linux")]
pub mod instances;
#[cfg(target_os = "linux")]
pub mod login;
#[cfg(target_os = "linux")]
pub mod managed;
#[cfg(target_os = "linux")]
pub mod profile;
#[cfg(target_os = "linux")]
pub mod provider;
#[cfg(target_os = "linux")]
pub mod quota;
#[cfg(target_os = "linux")]
pub mod runtime;
#[cfg(target_os = "linux")]
pub mod selection;
#[cfg(target_os = "linux")]
pub mod transcripts;
#[cfg(any(not(target_os = "linux"), test))]
pub mod unavailable;

use agentdrome_plugin_sdk::{Capability, Effect};
#[cfg(target_os = "linux")]
use agentdrome_plugin_sdk::{Manifest, Visibility};
use serde_json::{Value, json};

#[cfg(target_os = "linux")]
fn spec(app: &str) -> anyhow::Result<&'static agentdrome_native_spec::Adapter> {
    agentdrome_native_spec::lookup(app).ok_or_else(|| anyhow::anyhow!("不支持此受管应用"))
}

#[cfg(target_os = "linux")]
fn shared_keyring(app: &str) -> bool {
    spec(app).is_ok_and(|s| s.identity == agentdrome_native_spec::Identity::SharedKeyring)
}

fn runtime_schema() -> Value {
    json!({"type":"object","required":["app","instance","target","status"]})
}

fn runtime_status() -> Capability {
    Capability::new("runtime.status", "运行状态", Effect::Read)
        .input(json!({"type":"object","properties":{},"additionalProperties":false}))
        .resource("runtime")
        .output(runtime_schema())
}

#[cfg(target_os = "linux")]
pub fn manifest(id: &str, app: &str, name: &str, scope: &str) -> Manifest {
    let empty = json!({"type":"object","properties":{},"additionalProperties":false});
    let selector = json!({"type":"object","additionalProperties":false,"properties":{"account_id":{"type":"string","minLength":1}}});
    let mut manifest = Manifest::new(id, name, "本机实例、原生登录诊断、供应商与配额")
        .app(app)
        .instance("default").instance("desktop")
        .requires("provider.get")
        .requires("account.get")
        .requires("account.list")
        .capability(Capability::new("runtime.launch","本机 CLI 启动参数",Effect::Read)
            .input(json!({"type":"object","additionalProperties":false,"properties":{
                "account_id":{"type":"string","minLength":1},"instance_id":{"type":"string","minLength":1}}}))
            .visibility(Visibility::Private).resource("runtime")
            .output(json!({"type":"object","required":["mode"]})))
        .capability(Capability::new("instance.list","受管 CLI 实例",Effect::Read)
            .visibility(Visibility::Local).resource("runtime").input(empty.clone())
            .output(json!({"type":"object","required":["instances"]})))
        .capability(Capability::new("instance.save","保存受管 CLI 实例",Effect::Write)
            .description("仅用于显式指定此实例的下一次启动。同一账号共用原生配置目录，不更改默认选择或现有任务。")
            .visibility(Visibility::Local).resource("runtime")
            .input(instances::edit_schema(app)))
        .capability(Capability::new("instance.remove","删除受管 CLI 实例",Effect::Write)
            .visibility(Visibility::Local).resource("runtime")
            .input(json!({"type":"object","required":["id"],"additionalProperties":false,
                "properties":{"id":{"type":"string","minLength":1}}})))
        .capability(Capability::new("account.check","批量检查本机账号",Effect::Read)
            .visibility(Visibility::Local).resource("account")
            .description("按账号逐项核对本机登录或密钥登记状态，不刷新令牌或请求配额。")
            .input(json!({"type":"object","required":["ids"],"additionalProperties":false,
                "properties":{"ids":{"type":"array","uniqueItems":true,"minItems":1,"maxItems":32,
                    "items":{"type":"string","minLength":1}}}})))
        .capability(Capability::new("runtime.transcripts","受管 CLI 会话根目录",Effect::Read)
            .visibility(Visibility::Private).resource("runtime").input(empty.clone())
            .output(json!({"type":"object","required":["roots"],"additionalProperties":false,
                "properties":{"roots":{"type":"array","uniqueItems":true,"items":{"type":"string","minLength":1}},
                  "schema":{"const":2},"sources":{"type":"array","items":{"type":"object",
                    "required":["root","source_ref","instance","bindings"],
                    "properties":{"bindings":{"type":"array","items":{"type":"object","properties":{
                        "instance_ref":{"type":"string","minLength":36,"maxLength":36}
                    }}}}}},
                  "default_bindings":{"type":"array"},"deferred":{"type":"integer","minimum":0}}})))
        .capability(runtime_status())
        .capability(Capability::new("runtime.diagnostics","本机原生诊断",Effect::Read)
            .description("仅检查默认实例的共享配置或本地槽位与运行状态。不启动服务、不查询配额、不刷新登录。")
            .visibility(Visibility::Local).resource("runtime").input(empty.clone())
            .output(json!({"type":"object","required":["app","instance","status","warnings"]})))
        .capability(Capability::new("account.status", "原生登录状态", Effect::Read)
            .input(json!({"type":"object","additionalProperties":false,"properties":{
                "account_id":{"type":"string","minLength":1},"quota":{"const":true}}})).resource("account")
            .output(json!({"type":"object","required":["app","instance","status","source","warnings"]})))
        .capability(Capability::new("account.login", "官方登录指引", Effect::Read)
            .input(selector.clone()).resource("account")
            .description("请在目标节点的终端按官方提示登录。授权码只在官方客户端中输入，完成后在该节点核实登录。")
            .output(json!({"type":"object","required":["status","command"]})))
        .capability(Capability::new("account.verify", "核实本机登录", Effect::Read)
            .visibility(Visibility::Local).resource("account")
            .description("仅检查本机默认实例或指定账号的 CLI。不会自动登录、刷新令牌、请求配额或切换账号。")
            .input(json!({"type":"object","additionalProperties":false,"properties":{
                "account_id":{"type":"string","minLength":1},
                "account_revision":{"type":"integer","minimum":1}}}))
            .output(json!({"type":"object","required":["app","instance","scope","status","login_status","verified","message"]})))
        .capability(Capability::new("provider.activate", "启用供应商", Effect::Write)
            .input(json!({"type":"object","required":["provider_id"],"additionalProperties":false,
                "properties":{"provider_id":{"type":"string","minLength":1}}}))
            .resource("provider").description(scope)
            .output(json!({"type":"object","required":["app","provider_id","scope","revision","status"]})))
        .capability(Capability::new("provider.deactivate", "清除受管 CLI 选择", Effect::Write)
            .input(empty.clone()).resource("provider")
            .description("仅清除 default 实例的受管启动选择。下一次启动使用原生默认配置，保留账号、密钥与客户端设置。")
            .output(json!({"type":"object","required":["app","scope","status","message"]})))
        .capability(Capability::new("provider.selection", "受管配置备份", Effect::Read)
            .input(empty.clone()).resource("provider").visibility(Visibility::Local)
            .output(json!({"type":"object","required":["app","active","backups"]})))
        .capability(Capability::new("provider.rollback", "恢复受管配置", Effect::Write)
            .input(json!({"type":"object","additionalProperties":false,"required":["id"],
                "properties":{"id":{"type":"string","minLength":1}}}))
            .resource("provider").visibility(Visibility::Local)
            .output(json!({"type":"object","required":["app","scope","status","backup_id"]})))
        .capability(Capability::new("quota.native", "查询指定原生订阅", Effect::Refresh)
            .visibility(Visibility::Private).resource("quota")
            .input(json!({"type":"object","additionalProperties":false,"required":["scope"],
                "properties":{"scope":{"type":"string","enum":["current","managed"]},
                    "account_id":{"type":"string","minLength":1},"pool_ref":{"type":"string","minLength":1}}}))
            .output(json!({"type":"object","required":["status","metrics"]})))
        .capability(Capability::new("quota.collect", "刷新原生订阅配额", Effect::Refresh)
            .input(empty.clone()).resource("quota")
            .description("向官方客户端查询当前原生账号的配额，可能访问网络，不发送模型请求")
            .output(json!({"type":"object","required":["id","app","provider","at","status","metrics"]})));
    for (action, title) in [("start", "启动"), ("stop", "停止"), ("restart", "重启")] {
        let input = if action == "stop" {
            empty.clone()
        } else {
            json!({"type":"object","additionalProperties":false,
                "properties":{"proxy":{"type":"string","title":"代理 URL"},"no_proxy":{"type":"boolean","title":"禁用代理"}}})
        };
        manifest = manifest.capability(
            Capability::new(format!("runtime.{action}"), title, Effect::Write)
                .input(input)
                .resource("runtime")
                .description(if action == "start" {
                    "复用已运行的实例"
                } else {
                    "可能中断正在进行的任务"
                })
                .output(runtime_schema()),
        );
    }
    manifest
}

#[cfg(target_os = "linux")]
pub fn account(
    app: &str,
    instance: &str,
    source: &str,
    status: &str,
    mode: &str,
    warnings: Vec<&str>,
) -> Value {
    let mut value = json!({"app":app,"instance":instance,"source":source,"status":status,"mode":mode,"warnings":warnings});
    if matches!(status, "authenticated" | "signed_out") {
        value["authenticated"] = json!(status == "authenticated");
    }
    value
}

#[cfg(feature = "test-support")]
pub mod testing;
