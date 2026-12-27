//! Run the shipped SDK with the real checked runtime. The suspended async
//! continuation belongs to an old call even when another call releases it.
use super::{
    duplex::{context, query},
    *,
};

const ENTRY: &str = r#"
const manifest = {
  protocol: 1, id: 'sdk-demo', requires: ['metric.read'],
  capabilities: [
    { id: 'sample.read', effect: 'read', inject: ['metric.read'] },
    { id: 'sample.help', effect: 'read' }
  ]
}
export const apply = definePlugin(manifest, ctx => {
  let release, previous
  ctx.ad.handle('sample.help', () => 'help')
  ctx.ad.handle('sample.read', async input => {
    if (input.pause) {
      previous = new Promise(resolve => { release = resolve })
        .then(() => ctx.ad.call('metric.read', { old:true }))
        .catch(error => error.code)
      return 'armed'
    }
    release()
    const stale = await previous
    const current = await ctx.ad.call('metric.read', input)
    return { stale, current }
  })
})
"#;

#[tokio::test]
#[ignore = "requires local Node.js 24"]
async fn sdk_injected_calls_are_confined_to_their_own_async_context() {
    let f = Fixture::new();
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/cordis-sdk/index.mjs");
    let plugin = f.script("sdk-demo", &(fs::read_to_string(sdk).unwrap() + ENTRY));
    let mut address = scope("one", 7);
    address.capabilities.push("sample.help".to_owned());
    let service = f.host.mount(&plugin, address).await.unwrap();
    assert!(service.invoke("sample.read", json!({})).await.is_err());
    assert_eq!(
        service.invoke("sample.help", json!({})).await.unwrap(),
        "help"
    );

    let services = ["metric.read".to_owned()];
    let paused = query("one", json!({"pause":true}));
    let result = service
        .invoke_scoped(context(&plugin, &paused, &services), |_| async {
            panic!("suspended callback entered the host")
        })
        .await
        .unwrap();
    assert_eq!(result, "armed");
    let next = query("one", json!({"current":true}));
    let mut ran = 0;
    let result = service
        .invoke_scoped(context(&plugin, &next, &services), |params| {
            ran += 1;
            assert_eq!(
                params,
                json!({"capability":"metric.read","input":{"current":true}})
            );
            std::future::ready(Ok(json!(42)))
        })
        .await
        .unwrap();
    assert_eq!(ran, 1);
    assert_eq!(result, json!({"stale":"inactive_call","current":42}));
    service.unmount().await.unwrap();
}
