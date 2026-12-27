//! Synthetic JSON-RPC host used by native adapter integration tests.
pub mod portable;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};

pub struct Fixture<'a> {
    pub root: &'a Path,
    pub exe: &'a str,
    pub app: &'a str,
}

impl Fixture<'_> {
    #[cfg(target_os = "linux")]
    pub fn install_mock(&self, script: &str) {
        use std::{fs, os::unix::fs::PermissionsExt};
        let mock = self.root.join(self.app);
        fs::write(&mock, format!("#!/bin/sh\nset -eu\n{script}\n")).unwrap();
        fs::set_permissions(mock, fs::Permissions::from_mode(0o700)).unwrap();
    }

    pub fn invoke(
        &self,
        capability: &str,
        mode: &str,
        input: Value,
        preview: Value,
        callback: impl Fn(&str, &Value) -> Value,
    ) -> Value {
        let mut plugin = Command::new(self.exe)
            .env_clear()
            .current_dir(self.root)
            .env("AGENTDROME_HOST", self.root.join("agentdrome"))
            .env("AGENTDROME_PLUGIN_DATA", self.root)
            .env("AGENTDROME_HOME", self.root)
            .env("HOME", self.root)
            .env("PATH", self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut writer = plugin.stdin.take().unwrap();
        let mut lines = BufReader::new(plugin.stdout.take().unwrap()).lines();
        let call = json!({"jsonrpc":"2.0","id":1,"method":"invoke","params":{
            "node":"fixture","app":self.app,"instance":"default","capability":capability,
            "input":input,"phase":mode,"preview":preview}});
        writeln!(writer, "{call}").unwrap();
        let final_frame = loop {
            let frame: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            if frame["method"] != "host.call" {
                assert_eq!(frame["id"], 1);
                break frame;
            }
            let args = &frame["params"];
            let result = callback(args["capability"].as_str().unwrap(), &args["input"]);
            let reply = json!({"jsonrpc":"2.0","id":frame["id"],"result":result});
            writeln!(writer, "{reply}").unwrap();
        };
        assert!(plugin.wait().unwrap().success());
        assert!(lines.next().is_none());
        final_frame
    }
    pub fn direct(&self, capability: &str, mode: &str) -> Value {
        let frame = self.invoke(capability, mode, json!({}), Value::Null, |_, _| {
            panic!("unexpected dependency")
        });
        assert!(frame["error"].is_null(), "{frame}");
        frame["result"].clone()
    }
}
