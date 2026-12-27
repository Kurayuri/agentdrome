# 在本地开发插件

从源码根目录执行以下命令。示例只做本地试算或读取已保存的账本，不需要登录账号，不联网刷新，也不请求模型。

| 想学什么 | 选择哪个目录包 | 调用 |
| --- | --- | --- |
| 只用 Rust 编写一个 v1 进程插件 | `rust-quota` | `quota.check` 计算申请前剩余额度以及本次申请是否可用 |
| 用 TypeScript 编写最小只读服务 | `cordis-minimal` | `brief.show` 返回已保存的请求数，`brief.help` 说明数据来源 |
| 从 Rust 通过宿主调用 TypeScript，再读本机账本 | `usage-brief` | `brief.report` 输出请求数、最近配额读数和一条中文摘要 |

## 第一次构建

需要 Linux、Python 3.10 或更新版本。两个含 Rust 的包还需要 Rust 1.90 或更新版本、系统链接器及本地 Cargo 缓存中的锁定依赖。两个脚本组件都附带预构建 ESM，组装目录包无需 Node、npm 或 TypeScript。运行脚本组件时需要 [Node.js 24 和随宿主发布的 Cordis](cordis-runtime.md)。

```sh
DEMO="$(mktemp -d)"
python3 -B examples/usage-brief/build.py --output "$DEMO/packages"
ls "$DEMO/packages"
```

每个子目录都是一个可独立交付的包。只构建其中一个时，选择对应的命令。

```sh
python3 -B examples/usage-brief/build.py --kind rust  --output "$DEMO/native"
python3 -B examples/usage-brief/build.py --kind ts    --output "$DEMO/script"
python3 -B examples/usage-brief/build.py --kind mixed --output "$DEMO/mixed"
```

输出路径必须是现有目录下尚未创建的绝对路径，不能经过链接或 `..`。构建器使用私有临时目录，按固定文件清单复制内容。包内目录与 Rust 入口权限为 `0700`，其余文件为 `0600`。使用目标机器对应的架构构建 Rust 程序。向其他机器交付时，保留目录结构、内容和权限。

根 `manifest.json` 的 `minimum_host` 来自源码工作区版本。`components` 列出各自的插件 ID、v1 清单、运行时和相对入口。`resources` 对入口与页面逐个列出 SHA-256，便于核对实际交付的字节。核对程序来源和代码后再信任。摘要只能用来验证内容是否一致。

## 用独立 Rust 插件试算

`examples/rust-quota/src/main.rs` 将同目录项目的静态清单编入程序，调用 SDK 的 `serve` 处理一次 v1 请求。输入 `limit`、`used`、`requested` 都用相同单位的整数，申请量必须大于零。示例只计算申请前可用量，不会预留、写入或扣减额度。

已构建宿主时，可以从目录包单独取出原生程序，通过[现有 v1 安装入口](plugins.md)在临时节点试算。使用解压的发行包时，把 `AD` 改为该发行包中宿主的绝对路径。以下操作会运行已审查的本地程序。

```sh
AD="$PWD/target/debug/agentdrome"
(
  export HOME="$DEMO" AGENTDROME_HOME="$DEMO/node"
  "$AD" init --role standalone --name offline-quota
  "$AD" plugin install "$DEMO/packages/rust-quota/bin/example-offline-quota" --trust
  "$AD" plugin enable example-offline-quota --apply
  "$AD" plugin bind quota.check example-offline-quota --instance default --apply
  "$AD" --json invoke quota.check --input '{"limit":10,"used":4,"requested":6}'
)
```

本次结果包含 `{"allowed":true,"available":6}`。保持其他输入不变，把申请量改成 7，结果中的 `allowed` 会变成 `false`。

## 让 Rust 和 TypeScript 合作

1. `examples/usage-brief/src/main.rs` 通过 `ctx.call("brief.show", json!({}))` 请求简报。宿主必须确认已注入该依赖，旧宿主缺少确认时 SDK 拒绝执行。
2. `examples/usage-brief/script/index.mts` 用 `ctx.ad.handle` 分别注册简报和帮助。简报通过 `ctx.ad.call('telemetry.summary', {})` 读取已保存的汇总。节点、应用、实例、授权和代际由宿主确定。
3. 简报还会按当前调用获得的代理，尝试读取 `telemetry.quota` 的最近一条观测。只使用首个指标的百分比，读数含义由该来源定义。配额服务缺失、调用失败或没有可用观测时，`quota_percent` 为 `null`，文字显示“未知”。有效的 0 会显示为 0%。返回结果不包含账号、模型分组或观测明细。

在清单中，`requires` 列出插件可请求的服务，`inject` 只列出某一项能力必须等候的依赖。这里仅 `brief.show` 依赖汇总。撤下汇总后，`brief.show` 和下游的 `brief.report` 都需要等待。`brief.help` 仍可独立使用。再次启用兼容的汇总服务并收到就绪回执后，简报可以恢复。发布在同一个包里的组件仍分别授权、启停和绑定。

纯 TS 与混合示例都提供 `brief.show` 和 `brief.help`。若在同一节点启用两个示例，在「插件与套件 → 能力绑定」分别选择这两个能力，勾选「所有应用的默认实例」，把实现都选为 `usage-brief-ts`，逐项预演并确认。这样未指定应用的页面就能解析到混合包。只为 `codex / default` 设置绑定会保留这个应用的选择，其他应用以及未指定应用的入口仍可能有多个候选。远程操作需要[全局绑定委托](../v0.3/plugins.md)。

混合包的 `navigation` 定义阅读、简报和帮助入口。`ui/brief.html` 是静态视图，直接打开只显示读数说明和未读取状态。页面声明的查询范围限于该 TS 组件自己的两项公开读取。

目录包升级和回退都会核对已有绑定。指定应用或实例的绑定要求新组件继续支持该目标。保留通配绑定时，对应的应用或实例声明须与原来一致，包括顺序。若需要改变覆盖范围，请先在宿主中确认影响并解除相应绑定，升级后再选择目标。涉及持久状态的能力组仍需完成状态交接。

## 在新的临时节点安装混合包

在前面的 `DEMO` 和 `AD` 基础上执行。临时命令只操作指定的节点目录。先核对本机运行时和候选文件，再预演安装。

```sh
PKG="$DEMO/packages/usage-brief"
brief_demo() {
  HOME="$DEMO" "$AD" --home "$DEMO/brief-node" --json "$@"
}
brief_demo init --role standalone --name brief-demo
brief_demo plugin runtime
brief_demo plugin package inspect "$PKG"
brief_demo plugin package install "$PKG"
```

预演应显示 `action` 为 `install`，插件为 `usage-brief-rust` 和 `usage-brief-ts`。检查清单、两项运行时、入口、权限和依赖。确认整包 `sha256` 与检查结果一致后，将预演中的 `confirmation` 填入下方。两种摘要的用途不同。若确认失效，请重新检查并预演。

```sh
EXPECT='填写已核对的 confirmation'
brief_demo plugin package install "$PKG" --apply --trust --expect "$EXPECT"
brief_demo plugin package list
brief_demo plugin list
```

新组件初始停用，授权列表为空。核对注册的版本与摘要后，可启用两个组件，显式绑定到默认实例，再查询帮助、简报和文字摘要。

```sh
brief_demo plugin enable usage-brief-ts --apply
brief_demo plugin enable usage-brief-rust --apply
brief_demo plugin bind brief.help usage-brief-ts --instance default --apply
brief_demo plugin bind brief.show usage-brief-ts --instance default --apply
brief_demo plugin bind brief.report usage-brief-rust --instance default --apply
brief_demo invoke brief.help --app demo
brief_demo invoke brief.show --app demo
brief_demo invoke brief.report --app demo
```

新节点账本为空时，预期请求数为 0、配额未知。纯 TS 也可在另一个临时节点按同样步骤安装 `$DEMO/packages/cordis-minimal`。它只有 `example-brief` 一个组件和两项能力 `brief.show`、`brief.help`。

## 修改与验证

两个 Rust 项目各有自己的 `Cargo.lock`。构建器把示例、SDK 和契约源码放入同一个临时工作区，以避免本机目录改变 Cargo 的依赖标识。它使用 `--locked --offline`，不会改写源码目录。比较两次产物时，请使用相同源码、锁文件、工具链、架构和构建配置。

修改 Rust 程序或静态清单后，在新目录重建。修改 TS 时，参考 `packages/cordis-sdk/README.md`。以下源码校验需要 Node.js 24 和 Web 工作区锁定的 TypeScript。

```sh
node packages/cordis-sdk/build.mjs examples/cordis-minimal/index.mts --check examples/cordis-minimal/plugin
node packages/cordis-sdk/build.mjs examples/usage-brief/script/index.mts --check examples/usage-brief/script/plugin
node packages/cordis-sdk/build.mjs examples/usage-brief/script/index.mts --output "$DEMO/rebuilt"
(cd "$DEMO/rebuilt" && sha256sum --check SHA256SUMS)
```

`--check` 逐字节比对生成物。编辑后请先检查新输出，再一起更新对应的 `plugin/manifest.json`、`plugin/plugin.mjs` 和 `plugin/SHA256SUMS`，最后重新组装目录包。只将运行入口、页面和根清单交付给宿主。

```sh
python3 -B tests/framework/v03/package_examples.py --require-node -v
```

专项测试将两个合成请求和独立配额观测写入临时 SQLite 账本，再通过真实 Rust 进程、Node.js、Cordis 和账本插件验证调用链。测试夹具负责转发协议帧和模拟服务变更。它会核对撤下依赖、恢复、无权读取配额以及未授权启动等情况。默认从锁定源码离线构建账本程序。也可指定 `--bin /绝对路径/agentdrome`，使用该宿主同目录下的 `agentdrome-telemetry`。

有完整发行目录时，加 `--host-integration` 让真实宿主在三个独立节点安装包、启用组件及绑定能力，核对调用结果，以及撤下和恢复汇总服务的行为。

```sh
python3 -B tests/framework/v03/package_examples.py --bin "$AD" --host-integration -v
```
