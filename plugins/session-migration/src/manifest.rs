use agentdrome_plugin_sdk::{Capability, Effect, Manifest, Visibility};
use serde_json::{Value, json};

fn local(
    action: &str,
    title: &str,
    effect: Effect,
    args: Value,
    required: &[&str],
    output: &[&str],
) -> Capability {
    Capability::new(format!("session_migration.{action}"), title, effect)
        .resource("session-migration")
        .visibility(Visibility::Local)
        .input(json!({"type":"object","additionalProperties":false,
            "properties":args,"required":required}))
        .output(json!({"type":"object","required":output}))
}

pub fn migration() -> Manifest {
    let id = json!({"type":"string","pattern":"^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$"});
    let digest = json!({"type":"string","pattern":"^[a-f0-9]{64}$"});
    let copy = json!({"type":"integer","minimum":0,"maximum":65535,"default":0});
    let maps = json!({"type":"array","maxItems":64,"items":{"type":"object","required":["from","to"],
        "properties":{"from":{"type":"string","minLength":1,"maxLength":4095},
                      "to":{"type":"string","minLength":1,"maxLength":4095}},
        "additionalProperties":false}});
    Manifest::new("session-migration","Codex 离线会话迁移","本机终端操作。仅恢复到独立新目录，不登录、不启动客户端、不提交模型请求。")
        .permission("session-content").app("codex").instance("default")
        .capability(local("list","查看停机索引",Effect::Read,
            json!({"offset":{"type":"integer","minimum":0,"maximum":100000},
                   "limit":{"type":"integer","minimum":1,"maximum":50}}),
            &[],&["items","next_offset"]))
        .capability(local("backup","备份所选会话",Effect::Write,
            json!({"session_ids":{"type":"array","minItems":1,"maxItems":64,"uniqueItems":true,"items":id},
                "include_children":{"type":"boolean","default":false},"copy":copy,"expect":digest}),
            &["session_ids"],&["backup_id","sessions","verified","changed"]))
        .capability(local("verify","验证会话备份",Effect::Read,
            json!({"backup_id":digest}), &["backup_id"],&["backup_id","sessions","verified"]))
        .capability(local("restore","恢复到隔离目录",Effect::Write,
            json!({"backup_id":digest,"projects":maps,"providers":maps,"copy":copy,"expect":digest}),
            &["backup_id"],&["backup_id","restore_id","sessions","verified","changed"]))
        .capability(local("prepare","核实一个待续跑会话",Effect::Read,
            json!({"restore_id":digest,"session_id":id}),&["restore_id","session_id"],
            &["ready","revision","restore_id","session_id","project","provider","archived","parent_id","started","turn_sent"]))
        .capability(local("socket","只读检查本机已加载会话",Effect::Read,
            json!({"session_id":id}),&["session_id"],&["status","loaded","session_id","started","turn_sent"]))
}
