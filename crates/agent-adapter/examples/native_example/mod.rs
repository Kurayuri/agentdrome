//! This single-machine example can select a managed home but cannot start
//! processes, receive credentials, refresh a quota or configure an API.
mod identity;

use agentdrome_agent_adapter::{
    instances, login, managed, profile::Native, provider::Provider, selection, transcripts,
};
use agentdrome_native_spec::{Adapter, Identity, lookup};
use agentdrome_plugin_sdk::{Call, Context, Manifest, Phase, Role};
use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};

const APP: &str = "demo-cli";

fn reviewed() -> Result<&'static Adapter> {
    lookup(APP)
        .filter(|spec| spec.owner == "native-example" && spec.identity == Identity::MatchedAccount)
        .context("此发行版没有启用本机演示适配器")
}

fn manifest(spec: &Adapter) -> Manifest {
    let mut manifest = agentdrome_agent_adapter::manifest(
        spec.owner,
        spec.app,
        "本机 CLI 示例",
        "仅选择下次默认启动使用的本机演示账号和模型。",
    );
    manifest.description = "仅限单机的原生账号与受管启动示例。无网络请求或进程控制。".into();
    manifest.instances.retain(|name| name == "default");
    manifest.capabilities.retain(|c| {
        managed::is_managed(&c.id)
            || matches!(
                c.id.as_str(),
                "account.status" | "account.login" | "account.verify"
            )
    });
    for cap in &mut manifest.capabilities {
        if cap.id == "account.status"
            && let Some(fields) = cap.input_schema["properties"].as_object_mut()
        {
            fields.remove("quota");
        }
        if cap.id == "account.login" {
            cap.title = "本机演示登录指引".into();
            cap.description = "仅用于演示目录，不要提供真实凭据。".into();
        }
    }
    manifest
}

pub fn serve() -> Result<()> {
    let spec = reviewed()?;
    agentdrome_plugin_sdk::serve(manifest(spec), |ctx, call| handle(spec, ctx, call))
}

fn handle(spec: &Adapter, ctx: &mut Context, call: &Call) -> Result<Value> {
    // Public IDs have shared visibility across applications. node==local_node
    // alone does not distinguish a local invocation from an incoming hub call.
    ensure!(
        call.role == Role::Standalone
            && !call.local_node.is_empty()
            && call.node == call.local_node
            && call.instance == "default"
            && call.app == spec.app,
        "本机演示仅支持单机模式的默认实例"
    );
    match call.capability.as_str() {
        "instance.list" | "instance.save" | "instance.remove" => instances::handle(ctx, call),
        "runtime.launch" if call.input.get("instance_id").is_some() => instances::handle(ctx, call),
        "runtime.launch" => launch(ctx, call),
        "runtime.transcripts" => {
            Ok(json!({"schema":2,"roots":[],"sources":[],"default_bindings":[],"deferred":0}))
        }
        "provider.activate" => activate(ctx, call),
        "provider.deactivate" => Provider::deactivate(ctx, call),
        "provider.selection" => selection::history(ctx, call),
        "provider.rollback" => rollback(ctx, call),
        "account.verify" => login::verify(
            ctx,
            call,
            |_| Ok(identity::current(spec, call)),
            identity::evidence,
        ),
        "account.status" => identity::status(spec, ctx, call),
        "account.login" => {
            if let Some(profile) = Native::selected(ctx, call)? {
                return Ok(profile.login(spec.app));
            }
            ensure!(
                Provider::active(ctx, spec.app)?.is_none(),
                "已有受管选择，请指定账号或先清除选择再登录默认目录"
            );
            Ok(
                json!({"app":spec.app,"status":"action_required","scope":"current_login",
                "command":format!("agentdrome launch {} -- {}", spec.app, spec.login_args.join(" ")),
                "message":"在本机演示终端运行。请确保没有受管选择，仅使用合成身份。"}),
            )
        }
        _ => bail!("未知演示操作"),
    }
}

fn launch(ctx: &mut Context, call: &Call) -> Result<Value> {
    if let Some(profile) = Native::selected(ctx, call)? {
        return transcripts::launch(ctx, &call.app, profile.launch(), None);
    }
    let Some(provider) = Provider::active(ctx, &call.app)? else {
        return Ok(json!({"mode":"default"}));
    };
    let plan = Native::for_provider(ctx, &provider)?.launch_with(&provider);
    transcripts::launch(ctx, &call.app, plan, Some(&provider))
}

fn activate(ctx: &mut Context, call: &Call) -> Result<Value> {
    let provider = Provider::read(ctx, call)?;
    let profile = Native::for_provider(ctx, &provider)?;
    let mut plan = provider.summary("managed_cli", "preview");
    selection::describe(ctx, &mut plan, Some(&provider))?;
    plan["protocol"] = json!(provider.protocol);
    plan["account_id"] = json!(provider.account_id);
    plan["account_revision"] = json!(profile.revision().context("账号修订不可用")?);
    plan["command"] = json!(format!("agentdrome launch {}", call.app));
    plan["login"] = profile.login(&call.app)["command"].clone();
    plan["message"] =
        json!("仅影响下一次不指定账号或实例的本机启动。不会登录、修改客户端设置或发起请求。");
    if call.phase == Phase::Preview {
        return Ok(plan);
    }
    let backup = selection::save(ctx, call, &plan, Some(&provider), None)?;
    provider.bind(ctx.data_dir())?;
    plan["backup_id"] = json!(backup);
    plan["status"] = json!("verified");
    Ok(plan)
}

fn rollback(ctx: &mut Context, call: &Call) -> Result<Value> {
    let mut restore = selection::Rollback::load(ctx, call)?;
    ensure!(restore.details.is_none(), "不能恢复客户端设置");
    if let Some(previous) = &restore.previous {
        let profile = Native::for_provider(ctx, previous)?;
        restore.preview["account_id"] = json!(previous.account_id);
        restore.preview["account_revision"] = json!(profile.revision().context("账号修订不可用")?);
    }
    restore.finish(ctx, call, None, || Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentdrome_plugin_sdk::Visibility;

    #[test]
    fn example_is_gated_and_advertises_only_its_local_workflow() {
        let Some(spec) = lookup(APP) else {
            assert!(reviewed().is_err());
            return;
        };
        assert_eq!(reviewed().unwrap().owner, "native-example");
        let m = manifest(spec);
        assert_eq!(m.apps, [APP]);
        assert_eq!(m.instances, ["default"]);
        assert_eq!(m.requires, ["provider.get", "account.get", "account.list"]);
        assert!(m.permissions.is_empty());
        assert_eq!(m.capabilities.len(), 12);
        for id in [
            "provider.activate",
            "provider.deactivate",
            "provider.selection",
            "provider.rollback",
            "instance.list",
            "instance.save",
            "instance.remove",
            "account.status",
            "account.login",
            "account.verify",
        ] {
            assert!(m.find(id).is_some());
        }
        for id in ["runtime.launch", "runtime.transcripts"] {
            assert_eq!(m.find(id).unwrap().visibility, Visibility::Private);
        }
        let status = m.find("account.status").unwrap();
        assert!(status.input_schema["properties"].get("quota").is_none());
        let temp = tempfile::tempdir().unwrap();
        let mut ctx = Context::for_test(temp.path());
        let mut call: Call = serde_json::from_value(json!({"app":APP,"phase":"query",
            "node":"test","local_node":"test","instance":"default","capability":"runtime.launch",
            "input":{}}))
        .unwrap();
        assert_eq!(
            handle(spec, &mut ctx, &call).unwrap(),
            json!({"mode":"default"})
        );
        for role in [Role::Node, Role::Hub] {
            call.role = role;
            assert!(handle(spec, &mut ctx, &call).is_err());
        }
        call.role = Role::Standalone;
        call.node = "different".into();
        assert!(handle(spec, &mut ctx, &call).is_err());
    }
}
