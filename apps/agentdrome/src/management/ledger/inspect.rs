//! Only fixed, bundled readers. In particular the browser receives public
//! diagnostics, never telemetry.pending, outbox payloads or ack handles.
use super::*;

const PAGE: usize = 15;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Archives {
    #[serde(default)]
    offset: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    app: String,
    source: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
    #[serde(default)]
    offset: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Queue {
    app: String,
    #[serde(default)]
    offset: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Conflicts {
    app: String,
    #[serde(default)]
    after: u64,
}

impl Filter {
    fn input(&self) -> Outcome<Value> {
        let from = self.from.unwrap_or(0);
        if from < 0 || self.to.is_some_and(|to| to <= from) {
            return Err(invalid());
        }
        let mut request = json!({"app":self.app,"from":from});
        if let Some(source) = &self.source {
            source_id(source)?;
            request["node"] = json!(source);
        }
        if let Some(to) = self.to {
            request["to"] = json!(to);
        }
        Ok(request)
    }
}

async fn read(ctx: &Context<'_>, generation: u64, op: &str, input: Value) -> Outcome<Value> {
    let mut request = Invoke::new(op, input);
    let handler = if matches!(op, "telemetry.health" | "telemetry.conflicts") {
        request.app = ctx.scope.app.clone();
        "sync"
    } else {
        "telemetry"
    };
    ctx.app
        .core
        .builtin_query(&request, handler, generation)
        .await
        .map_err(|_| unavailable())
}

pub(super) async fn conflicts(ctx: &Context<'_>, generation: u64, after: u64) -> Outcome<Value> {
    if after > (1 << 53) - 1 {
        return Err(invalid());
    }
    let rows = read(
        ctx,
        generation,
        "telemetry.conflicts",
        json!({"after":after}),
    )
    .await?;
    project::conflicts(&rows)
}

pub(super) async fn query(ctx: &Context<'_>, generation: u64, input: Value) -> Outcome<Value> {
    match ctx.action.id {
        "ledger.backups" => {
            let page: Archives = decode(input)?;
            let rows = read(
                ctx,
                generation,
                "telemetry.backups",
                json!({"limit":PAGE,"offset":page.offset}),
            )
            .await?;
            project::archives(&rows)
        }
        "ledger.sources" | "ledger.exclusions" | "ledger.summary" => {
            let filter: Filter = decode(input)?;
            check_app(ctx, &filter.app)?;
            let mut input = filter.input()?;
            if ctx.action.id == "ledger.summary" {
                if filter.offset != 0 {
                    return Err(invalid());
                }
                let mut result = json!({});
                for channel in ["sessions", "gateway"] {
                    input["channel"] = json!(channel);
                    let raw = read(ctx, generation, "telemetry.summary", input.clone()).await?;
                    result[channel] = project::totals(&raw)?;
                }
                return Ok(result);
            }
            input["limit"] = json!(PAGE);
            input["offset"] = json!(filter.offset);
            let exclusions = ctx.action.id == "ledger.exclusions";
            let op = if exclusions {
                "telemetry.exclusions"
            } else {
                "telemetry.sources"
            };
            let data = read(ctx, generation, op, input).await?;
            project::sources(&data, &filter.app, filter.source.as_deref(), exclusions)
        }
        "ledger.delivery" => {
            let page: Queue = decode(input)?;
            check_app(ctx, &page.app)?;
            let raw = read(
                ctx,
                generation,
                "telemetry.health",
                json!({"diagnostics":true,"offset":page.offset,"limit":PAGE}),
            )
            .await?;
            if raw["app"] != page.app {
                return Err(unavailable());
            }
            project::delivery(&raw)
        }
        "ledger.conflicts" => {
            let page: Conflicts = decode(input)?;
            check_app(ctx, &page.app)?;
            conflicts(ctx, generation, page.after).await
        }
        _ => Err(invalid()),
    }
}
