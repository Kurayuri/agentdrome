# Cordis 服务订阅

服务就绪变化和本机账本更新只用于提示缓存可能过期。插件可在下一次获准查询时读取当前状态。事件允许合并和丢失，不能推进投递游标、代替离线队列或触发带有原请求权限的回调。

## 在插件中使用

在 [Cordis SDK](../../packages/cordis-sdk/README.md) 的 `definePlugin` 回调内登记监听器。每次挂载有独立的 Cordis 上下文，卸载时自动清理。需要提前退出时调用 `on` 返回的清理函数。

```js
const dirty = new Set()
if (ctx.ad.events) {
  ctx.ad.on('service.ready', hint => { dirty.add(hint.type) })
  ctx.ad.on('ledger.updated', hint => { dirty.add(hint.type) })
}
```

- `service.ready` 同时表示服务恢复和依赖丢失。监听器收到提示后不能假定服务已恢复。
- `ledger.updated` 仅表示本机账本可能变化。提示不提供模型、账号、请求、金额或其他业务数据。
- 监听器只收到冻结的 `{ type }` 对象，无服务代理和调用上下文。SDK 的 `ctx.ad.call` 需要独立的宿主调用，监听器也不能借用并发请求的代理。
- `ctx.ad.events` 表示当前环境支持本地监听。宿主单独决定是否允许某个主题。每个主题最多登记 32 个本地监听器，同一事件按登记顺序执行，返回值会被丢弃。监听器宜只做轻量的本地状态更新。

## 私有协议

[Bridge v1](cordis-runtime.md) 的服务模式可以协商 `features: ["call", "cancel", "events"]`。只有协商成功并使用带 `revision` 的动态挂载，运行时才会提供监听入口。旧握手和旧挂载继续工作。CLI 只使用 `["call", "cancel"]`，尝试协商事件会被拒绝。

三个请求都由宿主发出，使用 JSON-RPC 2.0 的递增数字 ID，每帧最多 64 KiB，含结尾换行。公共参数为 `app`、`instance`、`generation`、`revision`、`subscription`。前四项须与当前挂载一致，最后一项由宿主生成，为小写规范 UUID v4。成功回执原样返回参数，另含 `plugin` 和下表中的 `status`。未列出的参数一律拒绝。

| 方法 | 附加参数 | 状态 |
| --- | --- | --- |
| `subscribe` | `topics` 为获准主题的非空数组，仅允许上述两种名称，不得重复 | `subscribed` |
| `event` | `type` 为已订阅主题，`sequence` 为本订阅内严格递增的正整数，使用无前导零的十进制 u64 字符串，允许跳号 | `handled` 或 `ignored` |
| `unsubscribe` | 无 | `unsubscribed` 或 `ignored` |

同一次订阅的所有主题共享序号。旧序号、旧订阅或旧代际送来的提示会返回 `ignored`。当前订阅未获准的主题返回 `capability_mismatch`，未知主题和额外正文返回 `invalid_params`。监听器抛错仅返回固定的 `invoke_failed`，已开始处理的序号不会重放。`handled` 表示已完成本地分发，即使当时没有监听器也不会补送。

## 更换与撤销

1. 宿主核对 `mount` 的就绪回执、目标和授权后才发送 `subscribe`。同一修订只有一个订阅，重复发送完全相同的有效登记不会增加监听器。
2. 授权、目标或服务变化时，宿主先停发、清空待发提示并使旧回执失效。按原订阅标识发送 `unsubscribe`。运行时立即关闭新分发，跳过尚未开始的监听器，等待正在执行的监听器退出。原在途提示返回 `ignored`。
3. 撤销后不能复用原修订。宿主用更高的 `revision` 发起 `reconcile`，核对就绪子集和权限后用全新的订阅标识登记。若卸载后重建，同一应用和实例还需要更高的 `generation`。迟到的注销不能移除新订阅。
4. 运行时在服务修订推进、卸载或管道关闭时也会撤下剩余订阅。普通 `cancel` 仅处理业务调用。慢监听器超时后宿主须停止投递并等待撤销，宽限期结束仍不能退出时只终止该插件的子进程。

每个挂载最多处理一个在途事件，单个插件进程最多同时处理八个。满载时新提示返回 `busy`，宿主每个主题只保留一个待更新标志，空闲后重新核对权限并发送最新提示。独立调用、撤销和卸载仍可进入私有管道。

## 验证

在已具备 Node.js 24 的源码目录运行以下命令。测试使用真实 Cordis 和 SDK、合成宿主及独立临时目录，覆盖 100 轮启停、旧标识注销、慢处理期间的 1,000 次重复提示、并发上限、撤权清理、断管与 CLI 边界。

```sh
python3 -B tests/framework/v03/cordis_events.py --require-node -v
```
