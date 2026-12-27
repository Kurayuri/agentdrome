//! Construct a local authority without starting optional runtimes.
use super::*;

impl Core {
    pub async fn open(
        store: Store,
        node: Node,
        bundled: Vec<Bundled>,
        grants: Grants,
    ) -> anyhow::Result<Arc<Self>> {
        let registry = Registry::load(&store, bundled, &grants).await?;
        store.set("identity", &node)?;
        Ok(Self::assemble(store, node, registry, grants))
    }

    /// A stopped installation still answers authenticated supervisor requests.
    /// Do not discover, start, load or repair any installed plugin in this mode.
    pub fn maintenance(store: Store, node: Node) -> Arc<Self> {
        Self::assemble(store, node, Registry::default(), Grants::default())
    }

    pub(super) fn assemble(
        store: Store,
        node: Node,
        registry: Registry,
        grants: Grants,
    ) -> Arc<Self> {
        let lifecycle = lifecycle::Lifecycle::default();
        let registry = registry::State::new(registry, lifecycle.clone(), grants.clone());
        Arc::new(Self {
            node,
            pairing: SyncMutex::default(),
            store,
            #[cfg(target_os = "linux")]
            scripts: scripts::Host::new(registry.changes()),
            registry,
            lifecycle,
            pending: Mutex::new(HashMap::new()),
            mutation: RwLock::new(()),
            permits: Semaphore::new(32),
            events: broadcast::channel(128).0,
            grants,
        })
    }
}
