//! Integration with the packaged Node 24 runtime. The fixture records only
//! synthetic hints under its temporary plugin home.
mod pressure;
mod receipts;
use super::*;
use CordisTopic::{LedgerUpdated, ServiceReady};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const BOTH: &[CordisTopic] = &[ServiceReady, LedgerUpdated];
const ENTRY: &str = r#"
import { appendFileSync as mark, existsSync } from 'node:fs'
import { setTimeout as delay } from 'node:timers/promises'
export function apply(ctx) {
  const { instance, mode, on } = ctx.ad
  const write = file => mark(file, instance + '\n')
  ctx.effect(() => () => write('closed'))
  let borrowed
  ctx.ad.handle('sample.read', async (input, call) => {
    if (input?.borrow) {
      borrowed = call.services['metric.read']
      write('borrowed')
      while (!existsSync('finished')) await delay(5)
    }
    return [mode, typeof on]
  })
  if (!on) return
  on('service.ready', async hint => {
    if (instance === 'failure') throw new Error('private listener text')
    if (instance === 'stuck') await new Promise(() => setInterval(() => {}, 1000))
    if (instance.startsWith('slow')) {
      write('started-' + instance)
      while (!existsSync('release')) await delay(5)
    }
    if (borrowed) {
      try { await borrowed.call({}); write('escaped') }
      catch { write('refused') }
      finally { write('finished') }
    }
    if (Object.keys(hint).join(',') === 'type') write(hint.type)
  })
  on('ledger.updated', hint => write(hint.type))
}
"#;

fn activation(revision: u64) -> CordisActivation {
    CordisActivation {
        inject: [("sample.read".into(), vec![])].into(),
        services: vec!["metric.read".into()],
        revision,
    }
}

async fn mount(f: &Fixture, plugin: &CordisPlugin, instance: &str) -> CordisService {
    f.host
        .mount_with_events(plugin, scope(instance, 7), activation(1))
        .await
        .unwrap()
}

async fn wait_for(file: &Path) {
    timeout(Duration::from_secs(3), async {
        while !file.exists() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn explicit_negotiation_only_and_one_subscription_per_revision() -> anyhow::Result<()> {
    let f = Fixture::new();
    let plugin = f.script("updates", ENTRY);
    let old = f
        .host
        .mount_with_services(&plugin, scope("legacy", 7), activation(1))
        .await?;
    assert!(old.subscribe(1, BOTH).await.is_err());
    assert_eq!(
        old.invoke("sample.read", Value::Null).await?,
        json!(["service", "undefined"])
    );
    old.unmount().await?;
    let cli = f
        .host
        .invoke_cli_with_services(
            &plugin,
            scope("once", 7),
            activation(1),
            "sample.read",
            Value::Null,
        )
        .await?;
    assert_eq!(cli, json!(["cli", "undefined"]));
    let service = mount(&f, &plugin, "one").await;
    assert!(service.subscribe(1, &[]).await.is_err());
    assert!(
        service
            .subscribe(1, &[ServiceReady, ServiceReady])
            .await
            .is_err()
    );
    assert!(service.subscribe(2, BOTH).await.is_err());
    for revision in 1..=100 {
        let sub = service.subscribe(revision, BOTH).await?;
        let duplicate = service.subscribe(revision, BOTH).await?;
        assert!(service.subscribe(revision, &[ServiceReady]).await.is_err());
        assert!(sub.event(ServiceReady, 0).await.is_err());
        assert!(sub.event(ServiceReady, 1).await?);
        assert!(!duplicate.event(LedgerUpdated, 1).await?);
        assert!(duplicate.event(LedgerUpdated, u64::MAX).await?);
        if revision != 100 {
            assert!(service.reconcile(revision, vec![]).await.is_err());
            assert!(sub.active());
            service.reconcile(revision + 1, vec![]).await?;
        } else {
            sub.unsubscribe().await?;
            assert!(service.subscribe(revision, BOTH).await.is_err());
        }
        assert!(!duplicate.active());
        duplicate.unsubscribe().await?;
    }
    for topic in ["service.ready", "ledger.updated"] {
        assert_eq!(
            fs::read_to_string(f.data("updates").join(topic))?,
            "one\n".repeat(100)
        );
    }
    service.unmount().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn a_listener_cannot_borrow_a_live_invocation_or_issue_reverse_calls() -> anyhow::Result<()> {
    let f = Fixture::new();
    let plugin = f.script("updates", ENTRY);
    let data = f.data("updates");
    let service = mount(&f, &plugin, "one").await;
    let sub = service.subscribe(1, &[ServiceReady]).await?;
    assert!(sub.event(LedgerUpdated, 1).await.is_err());
    let query = duplex::query("one", json!({"borrow":true}));
    let services = ["metric.read".to_owned()];
    let call = duplex::context(&plugin, &query, &services);
    let run = service.invoke_scoped(call, |_| async { panic!("event started a dependency") });
    let (out, result) = tokio::join!(run, async {
        wait_for(&data.join("borrowed")).await;
        sub.event(ServiceReady, 1).await
    });
    assert_eq!(out?, json!(["service", "function"]));
    assert!(result?);
    assert!(data.join("refused").exists());
    assert!(!data.join("escaped").exists());
    service.unmount().await?;
    assert!(!sub.active());
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn rejected_receipts_do_not_revive_after_reauthorization() -> anyhow::Result<()> {
    let f = Fixture::new();
    let plugin = f.script("updates", ENTRY);
    let data = f.data("updates");
    let service = mount(&f, &plugin, "slow").await;
    let allowed = Arc::new(AtomicBool::new(true));
    let check = allowed.clone();
    let sub = service
        .subscribe_checked(
            1,
            BOTH,
            Arc::new(move || {
                if !check.load(Ordering::Acquire) {
                    return Err(Fault::new("private", "private authorization text"));
                }
                Ok(())
            }),
        )
        .await?;
    let copy = sub.clone();
    let in_flight = tokio::spawn(async move { copy.event(ServiceReady, 1).await });
    wait_for(&data.join("started-slow")).await;
    assert_eq!(
        sub.event(LedgerUpdated, 2).await.unwrap_err().code,
        "cordis_busy"
    );
    allowed.store(false, Ordering::Release);
    fs::write(data.join("release"), "")?;
    let error = in_flight.await?.unwrap_err();
    assert_eq!(error.code, "forbidden");
    assert!(!error.message.contains("private"));
    allowed.store(true, Ordering::Release);
    assert!(!sub.active());
    assert!(sub.event(LedgerUpdated, 2).await.is_err());
    assert!(!data.join("ledger.updated").exists());
    sub.unsubscribe().await?;
    service.reconcile(2, vec![]).await?;
    assert!(
        service
            .subscribe(2, BOTH)
            .await?
            .event(LedgerUpdated, 1)
            .await?
    );
    service.unmount().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn one_hundred_remounts_never_reuse_or_duplicate_a_subscription() -> anyhow::Result<()> {
    let f = Fixture::new();
    let plugin = f.script("updates", ENTRY);
    // Keep a sibling mounted to exercise reuse of the actual process.
    let sibling = mount(&f, &plugin, "sibling").await;
    let stable = sibling.subscribe(1, BOTH).await?;
    let mut old = None::<CordisSubscription>;
    for generation in 1..=100 {
        let service = f
            .host
            .mount_with_events(&plugin, scope("one", generation), activation(1))
            .await?;
        let current = service.subscribe(1, BOTH).await?;
        if let Some(handle) = old.take() {
            assert!(!handle.active());
            assert!(handle.event(ServiceReady, 2).await.is_err());
            handle.unsubscribe().await?;
        }
        assert!(current.event(ServiceReady, 1).await?);
        assert!(stable.event(LedgerUpdated, generation).await?);
        service.unmount().await?;
        old = Some(current);
    }
    assert_eq!(
        fs::read_to_string(f.data("updates").join("service.ready"))?,
        "one\n".repeat(100)
    );
    assert_eq!(
        fs::read_to_string(f.data("updates").join("ledger.updated"))?,
        "sibling\n".repeat(100)
    );
    sibling.unmount().await?;
    assert!(!stable.active());
    Ok(())
}
