//! Cancellation of an unmount waiter must not abandon a scope or a worker.
use super::*;

const MODULE: &str = r#"
import { appendFileSync, existsSync } from 'node:fs'
import { setTimeout } from 'node:timers/promises'
async function waitFor(file) {
  while (!existsSync(file)) await setTimeout(5)
}
export function apply(ctx) {
  const { instance, generation } = ctx.ad
  const mark = event => appendFileSync('events', event + ' ' + instance + ' ' + generation + '\n')
  ctx.effect(() => {
    const timer = setInterval(() => {}, 60000)
    return async () => {
      mark('closing')
      if (instance === 'slow' && generation === '1') await waitFor('finish')
      clearInterval(timer)
      mark('closed')
    }
  })
  ctx.ad.handle('sample.read', async input => {
    if (input.wait) {
      mark('reading')
      await waitFor('release')
    }
    return {pid: process.pid, generation}
  })
}
"#;

async fn wait_for_event(log: &Path, expected: &str) {
    timeout(Duration::from_secs(4), async {
        while !fs::read_to_string(log)
            .unwrap_or_default()
            .contains(expected)
        {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn cancelling_during_drain_still_reaps_the_last_scope_without_another_waiter() {
    let f = Fixture::new();
    let plugin = f.script("drain", MODULE);
    let data = f.data(&plugin.id);
    let events = data.join("events");
    let old = f.host.mount(&plugin, scope("one", 1)).await.unwrap();
    let reading = old.invoke("sample.read", json!({"wait":true}));
    let interrupt = async {
        wait_for_event(&events, "reading one 1").await;
        assert!(
            timeout(Duration::from_millis(20), old.unmount())
                .await
                .is_err()
        );
        let denied = old.invoke("sample.read", json!({})).await.unwrap_err();
        assert_eq!(denied.code, "cordis_stale_generation");
        fs::write(data.join("release"), []).unwrap();
    };
    let (result, ()) = tokio::join!(reading, interrupt);
    // Keep the old handle alive. Neither Drop nor a retry should be needed.
    reaped(&result.unwrap()).await;
    assert_eq!(
        fs::read_to_string(events).unwrap(),
        "reading one 1\nclosing one 1\nclosed one 1\n"
    );
    let new = f.host.mount(&plugin, scope("one", 2)).await.unwrap();
    old.unmount().await.unwrap();
    let result = new.invoke("sample.read", json!({})).await.unwrap();
    assert_eq!(result["generation"], "2");
    new.unmount().await.unwrap();
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn cancelling_during_script_cleanup_shares_one_ack_and_preserves_siblings() {
    let f = Fixture::new();
    let plugin = f.script("shared", MODULE);
    let data = f.data(&plugin.id);
    let events = data.join("events");
    let slow = f.host.mount(&plugin, scope("slow", 1)).await.unwrap();
    let other = f.host.mount(&plugin, scope("other", 1)).await.unwrap();
    let before = other.invoke("sample.read", json!({})).await.unwrap();
    tokio::select! {
        result = slow.unmount() => panic!("unmount returned before disposal: {result:?}"),
        () = wait_for_event(&events, "closing slow 1") => {}
    }
    // The previous lifecycle change still owns the wire. Cancelling a mount
    // waiting for admission must neither start it nor abort that worker.
    let queued = f.host.mount(&plugin, scope("queued", 1));
    assert!(timeout(Duration::from_millis(20), queued).await.is_err());
    let release = async {
        sleep(Duration::from_millis(20)).await;
        fs::write(data.join("finish"), []).unwrap();
    };
    let (first, second, ()) = tokio::join!(slow.unmount(), slow.unmount(), release);
    first.unwrap();
    second.unwrap();
    assert_eq!(
        fs::read_to_string(events).unwrap(),
        "closing slow 1\nclosed slow 1\n"
    );
    let next = f.host.mount(&plugin, scope("slow", 2)).await.unwrap();
    let queued = f.host.mount(&plugin, scope("queued", 1)).await.unwrap();
    assert_eq!(
        other.invoke("sample.read", json!({})).await.unwrap(),
        before
    );
    queued.unmount().await.unwrap();
    next.unmount().await.unwrap();
    other.unmount().await.unwrap();
    reaped(&before).await;
}

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn bulk_unmount_uses_one_control_slot_and_preserves_the_remaining_scope() {
    let f = Fixture::new();
    let plugin = f.script("bulk", MODULE);
    let other = f.host.mount(&plugin, scope("other", 1)).await.unwrap();
    let before = other.invoke("sample.read", json!({})).await.unwrap();
    let mut retiring = Vec::new();
    for index in 0..64 {
        let target = scope(&format!("scope-{index}"), 1);
        retiring.push(f.host.mount(&plugin, target).await.unwrap());
    }
    let all = futures_util::future::join_all(retiring.iter().map(CordisService::unmount));
    let (results, concurrent) = tokio::join!(all, other.invoke("sample.read", json!({})));
    for result in results {
        result.unwrap();
    }
    assert_eq!(concurrent.unwrap(), before);
    assert_eq!(
        other.invoke("sample.read", json!({})).await.unwrap(),
        before
    );
    let events = fs::read_to_string(f.data(&plugin.id).join("events")).unwrap();
    assert_eq!(
        events
            .lines()
            .filter(|s| s.starts_with("closed scope-"))
            .count(),
        64
    );
    other.unmount().await.unwrap();
    reaped(&before).await;
}
