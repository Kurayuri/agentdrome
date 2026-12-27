//! Exercise the shipped SDK, real Node worker and host callback lease together.
mod receipts;
use super::{
    duplex::{context, query},
    *,
};
use std::future::{pending, ready};
use tokio::sync::Notify;

const ENTRY: &str = r#"
import { appendFileSync, existsSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'
export const apply = definePlugin({
  protocol: 1, id: 'injection', requires: ['metric.read'],
  capabilities: [
    { id: 'sample.read', effect: 'read', inject: ['metric.read'] },
    { id: 'sample.help', effect: 'read' }
  ]
}, ctx => {
  const mark = phase => appendFileSync('events', phase + ' ' + ctx.ad.mode + '\n')
  ctx.effect(() => { mark('open'); return () => mark('close') })
  ctx.ad.handle('sample.read', input => ctx.ad.call('metric.read', input))
  ctx.ad.handle('sample.help', async input => {
    if (input.wait) {
      mark('waiting')
      while (!existsSync('release')) await delay(5)
      return ctx.ad.call('metric.read', 'late').catch(err => err.code)
    }
    if (input.optional) return ctx.ad.call('metric.read', input)
    return { pid: process.pid, mode: ctx.ad.mode }
  })
})
"#;

fn plugin(f: &Fixture) -> CordisPlugin {
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/cordis-sdk/index.mjs");
    f.script("injection", &(fs::read_to_string(sdk).unwrap() + ENTRY))
}

fn address() -> CordisScope {
    let mut address = scope("one", 7);
    address.capabilities.push("sample.help".into());
    address
}

fn grants() -> Vec<String> {
    vec!["metric.read".into()]
}

fn plan(revision: u64, services: Vec<String>) -> CordisActivation {
    CordisActivation {
        inject: [
            ("sample.read".into(), grants()),
            ("sample.help".into(), vec![]),
        ]
        .into(),
        services,
        revision,
    }
}

#[tokio::test]
async fn missing_extra_duplicate_or_reserved_declarations_never_start_the_runtime() {
    let f = Fixture::new();
    let p = plugin(&f);
    let mut missing = plan(1, grants());
    missing.inject.remove("sample.help");
    let mut extra = plan(1, grants());
    extra.inject.insert("other.read".into(), vec![]);
    let mut duplicate = plan(1, grants());
    duplicate
        .inject
        .insert("sample.read".into(), vec!["metric.read".into(); 2]);
    let mut reserved = plan(1, grants());
    reserved
        .inject
        .insert("sample.help".into(), vec!["plugin.install".into()]);
    let excessive = (0..257).map(|n| format!("service.{n}")).collect();
    for invalid in [missing, extra, duplicate, reserved, plan(1, excessive)] {
        let error = f
            .host
            .mount_with_services(&p, address(), invalid)
            .await
            .err()
            .unwrap();
        assert_eq!(error.code, "invalid_request");
    }
    assert!(!f.host.runtime.home.exists());
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn declaration_mismatch_cannot_change_a_mounted_legacy_scope() {
    let f = Fixture::new();
    let p = plugin(&f);
    let mut legacy = address();
    legacy.instance = "legacy".into();
    let s = f.host.mount(&p, legacy).await.unwrap();
    let before = s.invoke("sample.help", json!({})).await.unwrap();
    let mut wrong = plan(1, vec![]);
    wrong.inject.insert("sample.read".into(), vec![]);
    let fault = f
        .host
        .mount_with_services(&p, address(), wrong)
        .await
        .err()
        .unwrap();
    assert_eq!(fault.code, "cordis_capability_mismatch");
    assert_eq!(
        s.reconcile(2, grants()).await.unwrap_err().code,
        "cordis_invalid_state"
    );
    assert_eq!(s.ready().unwrap(), address().capabilities);
    assert_eq!(s.invoke("sample.help", json!({})).await.unwrap(), before);
    s.unmount().await.unwrap();
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn scope_publishes_only_the_checked_subset_and_rejects_stale_or_unauthorized_calls() {
    let f = Fixture::new();
    let p = plugin(&f);
    let s = f
        .host
        .mount_with_services(&p, address(), plan(0, vec![]))
        .await
        .unwrap();
    assert_eq!(s.ready().unwrap(), ["sample.help"]);
    let help = s.invoke("sample.help", json!({})).await.unwrap();
    let services = grants();
    let call = query("one", json!(42));
    let read = || {
        s.invoke_scoped(context(&p, &call, &services), |params| {
            ready(Ok(params["input"].clone()))
        })
    };
    assert_eq!(read().await.unwrap_err().code, "forbidden");
    assert_eq!(
        s.reconcile(0, grants()).await.unwrap_err().code,
        "cordis_stale_generation"
    );
    assert!(s.reconcile(1, vec!["metric.read".into(); 2]).await.is_err());
    assert_eq!(
        s.reconcile(1, grants()).await.unwrap(),
        address().capabilities
    );
    assert_eq!(read().await.unwrap(), 42);
    for names in [vec![], vec!["metric.read".into(), "other.read".into()]] {
        let fault = s
            .invoke_scoped(context(&p, &call, &names), |_| async {
                panic!("invalid grant reached executor")
            })
            .await
            .unwrap_err();
        assert_eq!(fault.code, "forbidden");
    }
    assert_eq!(
        s.reconcile(u64::MAX, vec![]).await.unwrap(),
        ["sample.help"]
    );
    assert!(s.reconcile(2, grants()).await.is_err());
    assert_eq!(s.invoke("sample.help", json!({})).await.unwrap(), help);
    assert!(read().await.is_err());
    s.unmount().await.unwrap();
    assert!(s.ready().is_err());
    assert!(s.reconcile(3, grants()).await.is_err());
    reaped(&help).await;
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn withdrawal_cancels_required_and_used_proxies_without_reviving_an_old_optional_proxy() {
    let f = Fixture::new();
    let p = plugin(&f);
    let s = f
        .host
        .mount_with_services(&p, address(), plan(1, grants()))
        .await
        .unwrap();
    let data = f.data(&p.id);
    let services = grants();
    let read = query("one", json!({}));
    let help = |input| {
        let mut call = query("one", input);
        call.capability = "sample.help".into();
        call
    };
    let optional = help(json!({"optional":true}));
    let waiting = help(json!({"wait":true}));
    let entered = Notify::new();
    let used = Notify::new();
    let required = s.invoke_scoped(context(&p, &read, &services), |_| {
        entered.notify_one();
        pending()
    });
    let running = s.invoke_scoped(context(&p, &optional, &services), |_| {
        used.notify_one();
        pending()
    });
    let independent = s.invoke_scoped(context(&p, &waiting, &services), |_| async {
        panic!("the old proxy was rebound")
    });
    let revoke = async {
        entered.notified().await;
        used.notified().await;
        while !fs::read_to_string(data.join("events"))
            .unwrap()
            .contains("waiting")
        {
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(s.reconcile(2, vec![]).await.unwrap(), ["sample.help"]);
        assert_eq!(
            s.reconcile(3, grants()).await.unwrap(),
            address().capabilities
        );
        fs::write(data.join("release"), []).unwrap();
    };
    let (a, b, c, ()) = timeout(Duration::from_secs(6), async {
        tokio::join!(required, running, independent, revoke)
    })
    .await
    .unwrap();
    assert_eq!(a.unwrap_err().code, "forbidden");
    assert_eq!(b.unwrap_err().code, "forbidden");
    assert_eq!(c.unwrap(), "service_failed");
    let fresh = s
        .invoke_scoped(context(&p, &read, &services), |_| ready(Ok(json!("new"))))
        .await
        .unwrap();
    assert_eq!(fresh, "new");
    s.unmount().await.unwrap();
    assert_eq!(
        fs::read_to_string(data.join("events")).unwrap(),
        "open service\nwaiting service\nclose service\n"
    );
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn one_shot_cli_never_inherits_service_authority_and_releases_every_mount() {
    let f = Fixture::new();
    let p = plugin(&f);
    let events = f.data(&p.id).join("events");
    let call = |id| {
        f.host
            .invoke_cli_with_services(&p, address(), plan(1, grants()), id, json!({}))
    };
    let pid = call("sample.help").await.unwrap();
    assert_eq!(pid["mode"], "cli");
    reaped(&pid).await;
    assert_eq!(call("sample.read").await.unwrap_err().code, "forbidden");
    let s = f
        .host
        .mount_cli_with_services(&p, address(), plan(1, grants()))
        .await
        .unwrap();
    let read = query("one", json!(41));
    let response = s
        .invoke_scoped(context(&p, &read, &grants()), |_| ready(Ok(json!(42))))
        .await
        .unwrap();
    assert_eq!(response, 42);
    s.unmount().await.unwrap();
    assert_eq!(
        fs::read_to_string(events).unwrap(),
        "open cli\nclose cli\n".repeat(3)
    );
}
