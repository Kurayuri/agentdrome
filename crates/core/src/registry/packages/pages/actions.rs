//! The journal outside Core owns the one-use approval. There is no unowned
//! inner ticket, second confirmation endpoint, or background replay.
use super::*;

impl PackagePageTarget {
    fn request(&self, capability: &str, input: Value) -> Outcome<Invoke> {
        if !input.is_object() {
            return Err(unavailable());
        }
        let mut req = Invoke::new(capability, input).app(&self.app);
        req.instance.clone_from(&self.instance);
        req.expected_plugin = Some(self.plugin.clone());
        Ok(req)
    }
}

impl Core {
    pub async fn package_page_read(
        &self,
        target: &PackagePageTarget,
        query: &str,
        input: Value,
        access: PackagePageAccess,
        authorize: impl Fn() -> Outcome<()> + Send + Sync,
    ) -> Outcome<Value> {
        let _slot = self
            .permits
            .try_acquire()
            .map_err(|_| Fault::new("busy", "Too many page queries"))?;
        let registry = self.registry.pin().await;
        let permitted = |page: &Page<'_>| {
            if page.visible(access) && page.queries.iter().any(|name| name == query) {
                Ok(())
            } else {
                Err(Fault::new(
                    "forbidden",
                    "Query is not available on this page",
                ))
            }
        };
        permitted(&self.selected_page(&registry, target)?)?;
        let req = target.request(query, input)?;
        let call = self.prepare(&req, &self.node.id, Phase::Query, None);
        let plugin = registry.plugin(&target.plugin)?;
        authorize()?;
        let result = self.executor(&registry).call(plugin, &call, None).await?;
        let current = self.registry.pin().await;
        permitted(&self.selected_page(&current, target)?)?;
        authorize()?;
        Ok(result)
    }

    pub async fn package_page_preview(
        &self,
        target: &PackagePageTarget,
        input: Value,
    ) -> Outcome<Value> {
        let _slot = self
            .permits
            .try_acquire()
            .map_err(|_| Fault::new("busy", "Too many page previews"))?;
        let registry = self.registry.pin().await;
        let page = self.selected_page(&registry, target)?;
        if page.effect == Effect::Read {
            return Err(unavailable());
        }
        let req = target.request(&target.capability, input)?;
        let call = self.prepare(&req, &self.node.id, Phase::Preview, None);
        let plugin = registry.plugin(&target.plugin)?;
        let preview = self.executor(&registry).call(plugin, &call, None).await?;
        let current = self.registry.pin().await;
        self.selected_page(&current, target)?;
        let manifest = &page.release.manifest;
        Ok(json!({
            "plugin":target.plugin, "app":target.app, "instance":target.instance,
            "capability":target.capability,"effect":page.effect,"title":page.entry.title,
            "generation":target.generation,"package_id":manifest.id,"version":manifest.version,
            "preview":preview,
        }))
    }

    pub async fn package_page_apply(
        &self,
        target: &PackagePageTarget,
        input: Value,
        approved: &Value,
        authorize: impl Fn() -> Outcome<()> + Send + Sync,
    ) -> Outcome<()> {
        let _gate = self.mutation.write().await;
        let pairing = self.pairing_generation();
        authorize()?;
        if self.package_page_preview(target, input.clone()).await? != *approved {
            return Err(unavailable());
        }
        let registry = self.registry.read().await;
        let page = self.selected_page(&registry, target)?;
        if page.effect == Effect::Read || self.pairing_generation() != pairing {
            return Err(unavailable());
        }
        let req = target.request(&target.capability, input)?;
        let call = self.prepare(
            &req,
            &self.node.id,
            Phase::Apply,
            Some(approved["preview"].clone()),
        );
        let plugin = registry.plugin(&target.plugin)?;
        authorize()?;
        self.executor(&registry)
            .managed_apply(plugin, &call)
            .await?;
        Ok(())
    }
}
