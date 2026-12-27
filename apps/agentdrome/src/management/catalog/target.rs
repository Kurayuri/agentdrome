use super::*;

pub(super) fn fields(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|k| value.get(*k).map(|v| ((*k).to_string(), v.clone())))
            .collect(),
    )
}

pub(super) fn rows<'a>(value: &'a Value, key: &str) -> Outcome<&'a [Value]> {
    value[key].as_array().map(Vec::as_slice).ok_or_else(changed)
}

pub(super) fn uncertain() -> Fault {
    Fault::new("outcome_unknown", "请重新读取目标状态，核实是否已保存。")
}

// Client diagnostics, uploaded data and paths never reach an error response.
pub(super) fn projected(error: Fault) -> Fault {
    match error.code.as_str() {
        "forbidden" => denied(),
        "storage_error" => storage(()),
        "conflict" => changed(),
        "outcome_unknown" => uncertain(),
        "invalid_request" => invalid(),
        _ => unavailable(),
    }
}

fn request(ctx: &Context<'_>, capability: &str, input: Value) -> Invoke {
    let mut req = Invoke::new(capability, input).app(&ctx.scope.app);
    req.instance.clone_from(&ctx.scope.instance);
    req
}

/// Match callback ownership to the catalogs used for review and readback.
/// Core pins this generation through both preview and commit.
pub(super) async fn require(
    ctx: &Context<'_>,
    generation: u64,
    plugin: &str,
    capability: &str,
    effect: Effect,
) -> Outcome<()> {
    let req = request(ctx, capability, json!({}));
    let (owner, builtin) = ctx
        .app
        .core
        .managed_resolution(&req, generation, effect)
        .await
        .map_err(projected)?;
    if !builtin || owner != plugin {
        return Err(unavailable());
    }
    Ok(())
}

pub(super) async fn read(
    ctx: &Context<'_>,
    plugin: &str,
    capability: &str,
    input: Value,
    generation: u64,
) -> Outcome<Value> {
    ctx.check()?;
    let req = request(ctx, capability, input);
    ctx.app
        .core
        .builtin_query(&req, plugin, generation)
        .await
        .map_err(projected)
}

pub(super) struct Write<'a> {
    plugin: &'a str,
    request: Invoke,
    effect: Effect,
    generation: u64,
}

impl<'a> Write<'a> {
    pub fn new(
        ctx: &Context<'_>,
        plugin: &'a str,
        capability: &str,
        input: Value,
        generation: u64,
    ) -> Self {
        Self {
            plugin,
            request: request(ctx, capability, input),
            effect: Effect::Write,
            generation,
        }
    }

    pub fn refresh(mut self) -> Self {
        self.effect = Effect::Refresh;
        self
    }

    pub async fn preview(&self, ctx: &Context<'_>) -> Outcome<Value> {
        ctx.check()?;
        ctx.app
            .core
            .builtin_preview(
                &self.request,
                self.plugin,
                self.generation,
                self.effect.clone(),
            )
            .await
            .map_err(projected)
    }

    pub async fn apply(self, ctx: &Context<'_>, draft: &Value) -> Outcome<Value> {
        self.apply_checked(ctx, draft, || Ok(())).await
    }

    pub async fn apply_checked(
        self,
        ctx: &Context<'_>,
        draft: &Value,
        check: impl FnOnce() -> Outcome<()> + Send,
    ) -> Outcome<Value> {
        ctx.check()?;
        ctx.app
            .core
            .builtin_apply(
                &self.request,
                self.plugin,
                self.generation,
                self.effect,
                draft,
                || {
                    ctx.check()?;
                    check()
                },
            )
            .await
            .map_err(projected)
    }
}
