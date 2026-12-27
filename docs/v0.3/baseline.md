# R01 · Linux v0.2.1 对照基线

2026-12-27 在 Linux x86_64 从 `4858d152741377ecb0a2848079aef5c6b915d66b` 两次独立导出和构建。两份归档与本机已有的 v0.2.1 发行包逐字节一致。不同平台和工具链需要重新建立对照数据。

- [构建与程序清单](baseline-inventory.json) 记录源码树、锁文件、系统、工具链、程序和协议清单摘要。59 个插件程序含可选组件与示例，另有宿主。默认注册的随附插件为 29 个。
- [脱敏回放与测量结果](baseline-measurements.json) 与[固定输入和预期输出](../../tests/framework/v03/baseline_vectors.json) 共同用于复核后续变化。两次离线回放的脱敏报告逐字节一致。
- 压缩包 74,359,427 字节，SHA-256 为 `896c81757a9de52ee3a59e44e92cd7a4c36a34804e9bb1126dbcf24444b2ee62`。解包后 174 个常规文件共 168,135,207 字节，含 `SHA256SUMS`。其中列出的 173 个文件全部校验通过。

## 复现

在包含基线提交的 Git 仓库运行。使用本机 Cargo 和 npm 缓存、支持 `tarfile.data_filter` 的 Python 和 Linux GNU 工具。基线代码来自 `git archive`，发行物复用该提交的构建、选件、路径映射与归档逻辑。首次运行选择新目录，脚本保留已有结果。

```sh
out=target/v03-baseline
./scripts/v03/baseline --output "$out"
binary="$PWD/$out/agentdrome-0.2.1-x86_64-unknown-linux-gnu/agentdrome"
python3 -B tests/framework/v03/baseline.py --bin "$binary" --output "$out/offline.json"
python3 -B tests/framework/v03/baseline.py --bin "$binary" --benchmark \
  --seed "$out/seed" --output "$out/measurements.json"
```

[构建脚本](../../scripts/v03/baseline) 保留源码、独立解包目录、`inventory.json` 和 `manifests.json`。清单摘要按 JSON 键排序、ASCII 转义、紧凑分隔符计算。[回放入口](../../tests/framework/v03/baseline.py) 只需要完整解包目录及测试代码。去掉 `--seed` 会在退出时清理临时状态。保留的 `seed/hub`、`seed/worker` 仅供隔离升级回退演练使用，含一次性节点身份和虚构账号材料，禁止发布。每次演练重新生成，原始种子保持停服。

[准备过程](../../tests/framework/v03/baseline_seed.py) 使用新 HOME、模拟程序路径、合成会话和离线配对。只向本机账本写入。未启动配对节点，未启动模型客户端，未向上游发送请求。以下检查均通过。

| 样本 | 预期与实测 |
| --- | --- |
| 固定路由 | 三种离线策略依次首选样本 1、2、3，核对候选次序与拒绝原因。外部脚本获准前不能调用私有选路，获准后选择固定实现。 |
| 本机检查器 | kicker 返回第一个空窗口，lmfpd 返回模型不符及 0.9 概率。二者均声明无联网。停用 lmfpd 后调用被拒。 |
| 外部脚本 | 安装并启用包内 Python 示例，将 21 加倍得到 42。 |
| 账本与队列 | 初次、修订后和重复同步分别接收 2、3、0 条。保留 3 条记录，修订为 2、2、1。输入、输出、缓存读、缓存写分别为 45、11、4、3，已知费用合计 0.0000505 美元，1 条费用未知。游标非空，2 个待传批次含 2、3 条，均指向原中心。 |
| 变更状态 | 持久化 Codex 固定路由绑定、私有选路授权、检查器停用和请求阶段过滤授权。检查过滤程序摘要与实际文件一致。 |

## 性能口径

[测量代码](../../tests/framework/v03/baseline_bench.py) 使用独立的单机目录。冷启动从创建进程到发布本机端口文件，按 1 毫秒间隔检查，随后验证 Web 首页可用。20 次 `serve` 启动的 P50 / P95 为 101.062 / 111.460 毫秒。未清除系统文件缓存。宿主空闲 RSS 为 17,860 KiB，热测期间宿主峰值 RSS 为 19,868 KiB，未合计子进程内存。

每项单独测量 20 次新 CLI 进程和 100 次回环 HTTP 调用。常驻服务复用连接，读操作预热一次，写操作包括预演与确认，每轮增加 1 条合成账目，最后核对 Token 和金额。P50 和 P95 取排序后第 `ceil(n × p)` 项。进程数在独立服务上通过 `strace` 记录成功执行程序的 PID，排除宿主，按 PID 去重，每项重复三次结果一致。该服务装有一个额外 Python 示例，启动时记录到 30 个子进程。计时期间不跟踪进程。

| 操作 | 新 CLI P50 / P95 毫秒 | 常驻 HTTP P50 / P95 毫秒 | 每次额外进程 |
| --- | ---: | ---: | ---: |
| routing.compare | 101.439 / 113.283 | 4.363 / 5.841 | 1 |
| kicker.check | 103.653 / 118.133 | 3.989 / 4.941 | 1 |
| lmfpd.inspect | 99.436 / 113.174 | 3.093 / 3.683 | 1 |
| example.double | 124.867 / 138.709 | 29.012 / 33.708 | 1 |
| telemetry.summary | 95.431 / 115.251 | 3.878 / 7.550 | 1 |
| telemetry.sync | 167.512 / 178.029 | 74.290 / 83.007 | 7 |

## 原版回归和长流对照

沿用上面的 `out` 和 `binary`。回环长流使用模拟上游，每种配置仅测一次。机器负载会影响时延，后续 T01 需同机复测基线与候选。

```sh
python3 -B "$out/src/tests/framework/routing.py" --bin "$binary" -v
python3 -B "$out/src/tests/framework/checks.py" --bin "$binary" -v
python3 -B "$out/src/tests/framework/stress/gateway_filter_stream.py" --bin "$binary" --check-limit
```

路由 4 项、检查器 3 项和长流 1 项均通过。262 块 SSE 在无过滤、请求与隐私两阶段、再加事件过滤时分别耗时 0.135、0.139、1.269 秒。首块延迟分别为 0.070、0.081、0.088 秒。第 4 次请求在已计量终态后收到无效事件并中断。第 5 次放行前 4096 块，第 4097 块计量后拦截，用时 17.676 秒。5 次模拟请求各入账一次，每次计 12 个输入与 260 个输出 Token，费用 0.000792 美元。
