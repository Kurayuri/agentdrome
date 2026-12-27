# Cordis 插件 SDK

用一个 JavaScript 或 TypeScript 文件和一份静态 v1 清单编写只读插件。构建器把运行所需的 SDK 代码和清单嵌入单个 ES 模块。使用者只需已核验的插件、[宿主运行时](../../docs/framework/cordis-runtime.md)和 Node.js 24，无需执行 npm 或编译 Rust。

## 从示例开始

在源码根目录执行以下命令。开发机需已有 Web 工作区的 TypeScript，版本与 `apps/web/package-lock.json` 一致。构建器只从 `apps/web/node_modules/typescript` 加载编译器，缺少依赖或版本不符会直接退出。它不运行项目脚本、插件或网络安装。

```sh
node packages/cordis-sdk/build.mjs examples/cordis-minimal/index.mts --output target/brief
node packages/cordis-sdk/build.mjs examples/cordis-minimal/index.mjs --check target/brief
(cd target/brief && sha256sum --check SHA256SUMS)
```

[样例](../../examples/cordis-minimal/README.md)的两种写法生成相同字节。新插件使用独立目录，复制其中一种入口和 `manifest.json`，调整插件 ID、版本、能力及依赖。编辑器配置可参考样例的 `tsconfig.json`，SDK 类型位于 [index.d.mts](index.d.mts)。构建器独立设置严格类型检查，支持 `.js`、`.mjs`、`.ts`、`.mts`，只接受 SDK 具名导入和静态清单默认导入。

`--output` 接受空目录或与本次构建完全一致的目录。修改源码后使用新的目录重建。`--check` 逐字节比较现有输出，遇到额外文件、链接或内容变化会失败。只交付 `manifest.json`、`plugin.mjs` 和 `SHA256SUMS`。构建器检查清单结构、标识、版本、导航、依赖和 schema 对象，完整 JSON Schema 校验与授权由宿主执行。

## 注册与调用

```ts
import { definePlugin } from '@agentdrome/cordis-sdk'
import manifest from './manifest.json' with { type: 'json' }

export const apply = definePlugin(manifest, ctx => {
  ctx.ad.handle('brief.help', () => ({ message: '使用已保存的汇总' }))
  ctx.ad.handle('brief.show', async (_input, call) => {
    call.signal.throwIfAborted()
    const summary = await ctx.ad.call<{ requests: number }>('telemetry.summary', {})
    if (!Number.isSafeInteger(summary.requests) || summary.requests < 0) throw Error('invalid count')
    return { requests: summary.requests }
  })
})
```

- 每个应用、实例和运行代际有各自的 `apply(ctx)`。在回调返回前，用 `ctx.ad.handle` 为每项活动能力注册一次处理器。宿主选择部分能力时，SDK 仅向其注册选中的处理器。当前 SDK 只接受 `effect: "read"`，写入与刷新需要宿主提供预演和确认阶段。
- `requires` 列出允许请求的服务。`capabilities[].inject` 是其中该能力必须具备的服务，名称不可重复。SDK 在执行处理器前检查必需服务的 v1 代理，其他已声明服务在调用时检查。可选服务缺失可捕获 `PluginError` 的 `service_unavailable` 并明确返回“未知”。
- `ctx.ad.call(id, input)` 只在当前处理器的异步调用链中有效。宿主绑定代理和目标，插件无需传入节点、凭证、代际或授权。服务异常归为 `service_failed`，未声明依赖为 `undeclared_service`。取消、退出或卸载后不能继续使用已结束调用的服务。SDK 不自动重试。
- J01 管道可以运行独立能力。尚无反向代理时，依赖处理器会在执行业务代码前失败，外层管道仅返回 `invoke_failed`。SDK 不能将本机文件或网络访问限制到声明的能力，启用前应审查和信任代码。

## 事件与清理

宿主提供订阅接口时，`ctx.ad.events` 在常驻模式为真。可在上述回调内加入以下片段。示例只处理本地状态，下一次查询仍需由宿主显式发起。

```ts
if (ctx.ad.mode === 'service' && ctx.ad.events) {
  const changed = new Set<string>()
  ctx.ad.on('ledger.updated', event => { changed.add(event.type) })
  ctx.ad.on('service.ready', event => { changed.add(event.type) })
  ctx.effect(() => {
    const timer = setInterval(() => changed.clear(), 60_000)
    return () => clearInterval(timer)
  })
}
```

事件只含类型，不提供正文、账号或原调用权限。单次 CLI 跳过订阅和定时器。`ctx.ad.on` 已登记清理，可调用返回的释放函数提前取消。额外资源用 `ctx.effect` 返回释放函数，或由插件初始化回调返回释放函数。异步初始化也应等待完成，清理应可重复调用。

## 验证

```sh
python3 -B tests/framework/v03/cordis_sdk.py --require-node -v
```

专项测试在隔离目录中加载真实 Cordis 与预构建入口，另用合成服务验证代理、并发、取消、事件和清理。合成回调只验证 SDK 契约，Rust 跨语言调用需由宿主桥接测试单独验证。
