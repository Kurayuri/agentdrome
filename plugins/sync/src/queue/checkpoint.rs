use super::*;
use agentdrome_metrics::text;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collector {
    pub id: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    pub cursor_version: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub collector: Option<Collector>,
    pub source_id: String,
    pub generation: String,
    pub cursor_version: u64,
}

impl Checkpoint {
    pub fn new(
        collector: Option<Collector>,
        app: &str,
        source_id: Option<String>,
        generation: Option<String>,
        version: Option<u64>,
    ) -> Result<Self> {
        // Old collectors have opaque cursors. They can only be reused with
        // the same executable identity and version, never across a rebind.
        let (source_id, generation, cursor_version) = match (source_id, generation, version) {
            (Some(s), Some(g), Some(v)) if v > 0 => (s, g, v),
            (None, None, None) => (app.to_owned(), "legacy".to_owned(), 0),
            _ => anyhow::bail!("incomplete collector checkpoint"),
        };
        text(&source_id)?;
        text(&generation)?;
        if let Some(v) = collector.as_ref().and_then(|c| c.cursor_version) {
            ensure!(v == cursor_version, "collector cursor contract mismatch");
        }
        Ok(Self {
            collector,
            source_id,
            generation,
            cursor_version,
        })
    }

    pub fn compatible(&self, active: Option<&Collector>) -> bool {
        match (&self.collector, active) {
            (Some(before), Some(now)) => {
                before.id == now.id
                    && before.digest == now.digest
                    && (now.cursor_version == Some(self.cursor_version)
                        || (before == now && now.cursor_version.is_none()))
            }
            (None, None) => true,
            _ => false,
        }
    }
}

impl Queue {
    /// Enabling or disabling readers must not circumvent a reviewed cutover.
    /// A first installation requires no binding. A different plugin ID must
    /// be explicitly selected, even if it is now the only remaining reader.
    /// The executable digest also distinguishes a reinstallation under the
    /// same external ID and version from a repair of the exact program.
    pub fn requires_review(&self) -> Result<bool> {
        let prior = self.checkpoint()?.and_then(|c| c.collector);
        Ok(!self.bound
            && matches!((&prior,&self.collector),(Some(a),Some(b)) if a.id!=b.id || a.digest!=b.digest))
    }
    pub fn checkpoint(&self) -> Result<Option<Checkpoint>> {
        if !self.table("checkpoints")? {
            return Ok(None);
        }
        let body:Option<String>=self.db.query_row("SELECT body FROM checkpoints
            WHERE node=?1 AND app=?2 AND cursor=(SELECT cursor FROM lanes WHERE node=?1 AND app=?2 AND lane='usage')",
            (&self.node,&self.app),|r|r.get(0)).optional()?;
        Ok(body.map(|s| serde_json::from_str(&s)).transpose()?)
    }

    pub(super) fn table(&self, name: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
            [name],
            |r| r.get(0),
        )?)
    }
}
