# Linux 上的 Cordis 运行时

Linux x86_64 构建随宿主提供 `@deepseek-ai/cordis@4.3.0` 和锁定的依赖。需要运行脚本插件时，由管理员在本机提供 **Node.js 24**。只使用 Rust 和原有 v1 进程插件时，无需安装 Node。普通启动和账本查询不会为检测脚本环境而启动 Node。

脚本进程使用本机用户权限。独立进程可以隔开不同插件的内存状态，仍能访问该用户可读写的文件。请只启用审查并信任的插件。

## 检查本机

在解压后的发行目录中，先通过可信渠道核对压缩包及根清单的 SHA-256。再检查安装内容，最后按需显式检测 Node。

```sh
sha256sum --check --quiet SHA256SUMS
(cd runtime/cordis && sha256sum --check --quiet SHA256SUMS)
./agentdrome --json plugin runtime
```

成功时返回 `node` 和 `cordis` 版本。检测失败时命令以非零状态退出。以下操作仅用于本机安装和排障。

- 找不到 Node 或主版本不符时，检查实际启动宿主的用户环境。宿主从 `PATH` 的绝对目录查找 `node`。也可通过 `AGENTDROME_NODE_BIN` 指定可执行文件的绝对路径。显式配置无效时不会改用另一个版本。
- 在交互式终端设置的变量只影响该终端启动的进程。使用[用户服务](../v0.3/services.md)时，请核对服务进程的环境。
- 若程序提示资源损坏，从同一份已核验的发行包恢复整个 `runtime/cordis` 目录。不要混用其他版本的文件，或用 npm 在发行目录内重新安装。安装树与宿主绑定，重写磁盘清单无法更改宿主接受的资源。

## 私有管道与取消

Rust 通过子进程的私有管道交换 Bridge v1 帧，不监听额外端口。握手必须同时协商调用和取消，插件标识、摘要、应用、实例和代际均由宿主确定。单次调用只获得宿主传入的服务代理。插件的反向请求只能携带服务名和输入。请求标识将乱序回复归还给原调用。

同一插件进程最多接受 16 个在途普通请求。回调、取消和普通请求分开处理，满载时返回繁忙。取消只终止对应请求。丢失边界的半帧或伪造父调用会使该插件连接失效。接收者要重新核实业务结果，宿主不会重发。

以下开发测试分别覆盖真实 Node 与合成宿主、Rust 与真实脚本的往返、并发乱序、挂起、取消、撤权及错误对端。需在源码目录运行，且本机已有 Node 24 和所需离线构建依赖。

```sh
python3 -B tests/framework/v03/cordis_bridge.py --require-node -v
cargo test --locked --offline -p agentdrome-core --lib cordis:: -- --include-ignored
```

## 升级和回退

保留 `agentdrome`、同级插件程序、`web/` 和 `runtime/cordis/` 的相对位置。运行时有自己的 `SHA256SUMS`，它和所列文件都受发行包根清单保护。[升级预检](../v0.3/updates.md)逐项核对两份清单，无需启动 Node。原有 0.2.1 发行包可以完全不含运行时。仍使用 0.2.1 版本号的开发包一旦带有运行时，就须提供完整目录。0.2.2 及更新版本须带有运行时。

## 从源码离线重建

源码包内的 `runtime/cordis/package-lock.json` 锁定本地 `vendor/*.tgz` 及其 SHA-512。使用 Python 3.10 或更高版本即可单独生成和复核资源。输出目录应与源码目录分开。

```sh
python3 -B scripts/cordis.py build --output "$PWD/target/preview/runtime/cordis"
python3 -B scripts/cordis.py verify --output "$PWD/target/preview/runtime/cordis"
```

生成过程不联网，不调用 Node 或 npm，不运行依赖包脚本。运行目录仅包含清单选定的文件。依赖的版权说明在 `runtime/cordis/NOTICES.md`。三份原始许可分别保留在源码压缩依赖的 `package/LICENSE` 和运行目录的 `node_modules/<包名>/LICENSE`。

完整宿主可使用 `python3 -B scripts/distribution.py build --offline` 构建，需要本地已有 Cargo 依赖。构建 Web 控制台还需 Node、npm 和已缓存的 Web 前端依赖。运行 `./scripts/framework build --offline` 可一次完成两部分。[工程验收](verification.md)中的 Linux 打包步骤还会要求 Node 24，以便在解压后的安装目录中分别检查有 Node 和无 Node 的行为。

开发者可运行 `./scripts/framework test --offline --require-node`，加入真实 Node 子进程的生命周期、取消、隔离和退出检查。常规 `cargo test` 不要求本机安装 Node。执行 `./scripts/framework package --offline` 会自动加入这些检查。
