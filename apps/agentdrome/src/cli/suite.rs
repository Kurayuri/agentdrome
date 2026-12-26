use super::*;
#[derive(Subcommand)]
pub(super) enum SuiteCommand {
    /// Show recommendations, active choices and grant differences
    List,
    Show {
        id: String,
    },
    /// Register this suite, enabling missing bundled modules only
    Install(Change),
    /// Reconcile a registered suite with the installed distribution
    Upgrade(Change),
    /// Release suite-managed modules that have no remaining owners
    Remove {
        id: String,
        #[arg(long)]
        apply: bool,
    },
}

#[derive(clap::Args)]
pub(super) struct Change {
    id: String,
    /// Include an optional implementation already trusted on this host
    #[arg(long)]
    include: Vec<String>,
    #[arg(long)]
    apply: bool,
}

impl SuiteCommand {
    pub(super) async fn run(self, client: &Client) -> Result<Value> {
        let (action, change) = match self {
            Self::List | Self::Show { .. } => {
                let mut result = client.rpc("snapshot", json!({})).await?;
                let suites = result["suites"].take();
                if let Self::Show { id } = self {
                    return suites
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|s| s["id"] == id)
                        .cloned()
                        .context("unknown suite");
                }
                return Ok(suites);
            }
            Self::Install(change) => ("install", change),
            Self::Upgrade(change) => ("upgrade", change),
            Self::Remove { id, apply } => (
                "remove",
                Change {
                    id,
                    apply,
                    include: vec![],
                },
            ),
        };
        let req = Invoke::new(
            "plugin.suite",
            json!({"id":change.id,"action":action,"include":change.include}),
        );
        client.action(req, "", change.apply).await
    }
}
