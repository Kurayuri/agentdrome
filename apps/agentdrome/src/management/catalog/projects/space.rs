//! Project adapters persist absolute paths. Browser contracts only ever
//! carry a name selected from the operator's existing W07 workspace list.
use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Spaces(BTreeMap<String, String>);

impl Spaces {
    pub fn load(ctx: &Context<'_>) -> Outcome<Self> {
        let mut available = BTreeMap::new();
        for name in instances::workspaces(ctx.app, ctx.actor)? {
            if let Ok(path) = instances::workspace(ctx.app, ctx.actor, &name)
                && let Some(path) = path.to_str()
            {
                available.insert(name, path.to_owned());
            }
        }
        Ok(Self(available))
    }

    pub fn input(&self, mut input: Value) -> Outcome<Value> {
        if let Some(value) = input.get_mut("workspace") {
            let key = value.as_str().ok_or_else(invalid)?;
            *value = json!(self.0.get(key).ok_or_else(denied)?);
        }
        Ok(input)
    }

    fn redact(&self, row: &mut Value) -> Outcome<()> {
        if let Some(workspace) = row.get_mut("workspace")
            && !workspace.is_null()
        {
            let path = workspace.as_str().ok_or_else(changed)?;
            let (name, _) = self.0.iter().find(|(_, p)| *p == path).ok_or_else(denied)?;
            *workspace = json!(name);
        }
        Ok(())
    }

    pub fn describe(&self, mut data: Value) -> Outcome<Value> {
        self.redact(&mut data)?;
        for field in ["before", "after", "record"] {
            if let Some(record) = data.get_mut(field) {
                self.redact(record)?;
            }
        }
        for field in ["profiles", "records"] {
            if let Some(rows) = data.get_mut(field) {
                rows.as_array_mut()
                    .ok_or_else(changed)?
                    .retain_mut(|row| row.get("workspace").is_some() && self.redact(row).is_ok());
            }
        }
        if data.get("profiles").is_some() {
            data["workspaces"] = json!(self.0.keys().collect::<Vec<_>>());
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_filter_drops_other_operators_and_unmapped_receipts() {
        let view = Spaces(BTreeMap::from([(
            "default".into(),
            "/owner/project".into(),
        )]));
        let data = view.describe(json!({
            "profiles":[{"workspace":null},{"workspace":"/owner/project"},{"workspace":"/other/project"}],
            "records":[{"workspace":"/other/project","receipt":"hidden"}]
        })).unwrap();
        assert_eq!(
            data["profiles"],
            json!([{"workspace":null},{"workspace":"default"}])
        );
        assert_eq!(data["records"], json!([]));
        for path in ["/other/project", "/owner/project", "../project", "unknown"] {
            assert!(view.input(json!({"workspace":path})).is_err());
        }
        assert!(
            view.describe(json!({"record":{"workspace":"/other/project"}}))
                .is_err()
        );
        assert_eq!(
            view.input(json!({"workspace":"default"})).unwrap()["workspace"],
            "/owner/project"
        );
        let draft = view
            .describe(
                json!({"workspace":"/owner/project","before":{"workspace":"/owner/project"},
            "after":{"workspace":"/owner/project"}}),
            )
            .unwrap();
        assert!(!draft.to_string().contains("/owner"));
    }
}
