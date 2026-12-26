//! Source identity always comes from the paired transport. For v2, recompute
//! the durable receipt before invoking the ledger and recheck its contract
//! inside the selected registry snapshot, even after a successful probe.
use super::*;

fn accepts_v2(cap: &Capability) -> bool {
    cap.input_schema["x-data-versions"]
        .as_array()
        .is_some_and(|v| v.contains(&json!(2)))
}

fn verify(peer: &str, app: &str, hub: &str, params: &Value) -> Outcome<(i64, String)> {
    let lane = params["lane"]
        .as_str()
        .filter(|s| {
            matches!(*s, "usage" | "quota")
                || s.strip_prefix("quota:")
                    .is_some_and(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit()))
        })
        .ok_or_else(invalid)?;
    let id = params["id"]
        .as_i64()
        .filter(|v| *v > 0)
        .ok_or_else(invalid)?;
    let key = if lane == "usage" {
        "records"
    } else {
        "observations"
    };
    let input = &params["input"];
    if !input.as_object().is_some_and(|v| v.len() == 1)
        || !input[key]
            .as_array()
            .is_some_and(|v| (1..=2000).contains(&v.len()))
    {
        return Err(invalid());
    }
    let digest =
        delivery_digest(peer, app, lane, hub, id, &input.to_string()).map_err(|_| invalid())?;
    if params["digest"] != digest {
        return Err(invalid());
    }
    Ok((id, digest))
}

impl App {
    pub(super) async fn receive_batch(&self, peer: &str, req: Request) -> Outcome<Value> {
        let app = req.params["app"]
            .as_str()
            .filter(|s| valid_id(s))
            .ok_or_else(invalid)?;
        let input = &req.params["input"];
        let invoke = Invoke::new("telemetry.ingest", input.clone()).app(app);
        if req.method == "ingest.supported" {
            return Ok(json!({"v2":accepts_v2(&self.core.resolved_capability(&invoke).await?)}));
        }
        // A peer cannot assert that the hub observed a gateway response.
        if input["records"].as_array().is_some_and(|rows| {
            rows.iter().any(|v| {
                v["source"] == "gateway"
                    || v["id"].as_str().is_some_and(|s| s.starts_with("gateway:"))
            })
        }) {
            return Err(forbidden());
        }
        if req.method == "ingest" {
            return self.core.service(&invoke, peer, None).await;
        }
        let hub = format!(
            "{}:{}",
            self.public.id,
            self.public.fingerprint().map_err(|_| invalid())?
        );
        let (id, digest) = verify(peer, app, &hub, &req.params)?;
        let incompatible = || Fault::new("upgrade_hub", "Center ledger does not support v2");
        let mut ack = self
            .core
            .service_checked(&invoke, peer, None, |cap| {
                if accepts_v2(cap) {
                    Ok(())
                } else {
                    Err(incompatible())
                }
            })
            .await?;
        if ack["data_version"] != 2 {
            return Err(incompatible());
        }
        ack["id"] = json!(id);
        ack["digest"] = json!(digest);
        Ok(ack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipt_binds_identity_lane_and_exact_payload() {
        let body = json!({"records":[{"cost_usd":"0.000000000000000001","model":"模型"}]});
        let digest = delivery_digest("node", "app", "usage", "hub", 9, &body.to_string()).unwrap();
        let proof = json!({"lane":"usage","input":body,"digest":digest,"id":9});
        assert!(verify("node", "app", "hub", &proof).is_ok());
        for (node, app, hub) in [
            ("other", "app", "hub"),
            ("node", "other", "hub"),
            ("node", "app", "other"),
        ] {
            assert!(verify(node, app, hub, &proof).is_err());
        }
        for (key, v) in [
            ("id", json!(1)),
            ("lane", json!("quota")),
            ("input", json!({"records":[{}]})),
        ] {
            let mut changed = proof.clone();
            changed[key] = v;
            assert!(verify("node", "app", "hub", &changed).is_err());
        }
    }
}
