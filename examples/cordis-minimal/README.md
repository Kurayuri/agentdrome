# 只读用量简报

`plugin/` 含一份已构建的 Cordis 组件。使用前先核对发行包和[本机运行时](../../docs/framework/cordis-runtime.md)，再从此目录执行以下命令核对两个文件。

```sh
(cd plugin && sha256sum --check SHA256SUMS)
```

`brief.help` 独立返回说明。`brief.show` 通过宿主向已授权的 `telemetry.summary` 请求保存的汇总，只返回非负整数 `requests`。缺少服务代理时，简报拒绝调用，帮助仍可使用。样例不读取账号、不刷新配额、不请求模型。

源码包提供两种等价写法 `index.mjs` 和 `index.mts`，共用同一份静态清单 `manifest.json`。从源码根目录可离线重建并与已交付组件比较。构建需要 Node.js 24 与 Web 工作区已锁定的 TypeScript。运行组件无需安装开发依赖。

```sh
node packages/cordis-sdk/build.mjs examples/cordis-minimal/index.mts --check examples/cordis-minimal/plugin
node packages/cordis-sdk/build.mjs examples/cordis-minimal/index.mjs --output target/brief-js
python3 -B tests/framework/v03/cordis_sdk.py --require-node -v
```

SDK 说明与事件、资源清理模板见源码中的 `packages/cordis-sdk/README.md`。组件入口由宿主加载，无需直接执行 `plugin.mjs`。当前 J01 管道支持独立帮助能力。测试使用合成汇总服务单独验证简报逻辑。
