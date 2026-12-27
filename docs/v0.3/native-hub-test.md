# B05 · SSH Hub 版本管理离线回归

本用例补充 [B05 原生客户端验收](operations.md)。正式发行包的同会话验收独立运行。本用例另开一个 Chromium 上下文，用原版中心和配套的临时测试节点，管理员通过页面配对中心和节点、授予权限并逐次审批。

## 运行

在 Linux x86_64 或 aarch64 上准备好宿主、内置插件、Web 构建和 Playwright Chromium。还需 Node.js 24、Python 3、OpenSSL、允许创建网络命名空间的 Bubblewrap，以及离线可用的 Cargo 依赖。使用 `./scripts/framework build --offline` 生成带有 `agentdrome-distribution.json` 的测试构建。默认使用 `target/debug` 和 `apps/web/dist`。可用 `AGENTDROME_TEST_BIN`、`AGENTDROME_TEST_PLUGINS`、`AGENTDROME_TEST_WEB` 分别选择已有构建。仓库根目录执行下列命令。

```sh
node apps/web/test/v03/native-hub.mjs
cargo test --offline --locked -p agentdrome-antigravity --lib hub::update::tests
```

浏览器脚本在临时构建目录对原 Antigravity 插件源码启用 `reqwest/rustls-tls-native-roots` 和 `reqwest/system-proxy` 两项依赖特性，使目标进程能使用临时 CA 和本机测试代理。临时主机只信任与这份特性构建配套的程序摘要，正式主机不会接受这个变体。源码中的发行地址、主机名校验、版本选择、校验和、安装锁、文件发布与回退逻辑均保留。测试不改系统信任、生产配置、宿主或已有插件文件。

## 核对项

1. 运行环境只有回环网络。HTTPS 镜像仅监听 `127.0.0.1`，只响应两个固定发行主机的指定路径，不转发请求。无法建立隔离环境时，脚本停止。
2. 目标初次核验无安装。取消联网检查、取消安装均不请求镜像。检查只读索引和对象元数据，安装重新核对两者后才下载指定代际的对象。
3. 先安装 1.0.0，再预演 2.0.0。镜像在预演后更换候选时，页面可能显示“结果未知”。测试主动回读，核对镜像无下载、原选择及文件保持不变。
4. 撤回 `native.network:agy` 后旧预演不能发出请求。重新委托并另行审批后安装第二版，检查两份程序文件的字节、权限、摘要、代际和下次启动选择。
5. 再次撤回联网权限，停止节点和镜像，移除测试代理及 CA 环境，改用整套原发行宿主及插件在原测试目录重新启动节点。中心回读双版本，核对联网和安装按钮禁用，再用 `native.install:agy` 离线回退并确认两个程序都保留。

两个合成发行物分别取自本机 `/usr/bin/true` 和 `/usr/bin/false`，用作同架构 ELF 文件，测试不会启动它们。此结果不证明厂商公网发行源可用、厂商签名或真实 SSH Hub 服务可启动。
