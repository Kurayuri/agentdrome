# T01 · Linux 同机性能实验

在源码树运行 `tests/framework/v03/benchmark.py`。正式对照在同一个 Python 进程内重测[冻结基线](../v0.3/baseline.md)和候选。旧文档中的历史耗时只用于复核方法。报告按路径列出绝对成本，并保留逐次样本。

## 准备

- 使用同一台空闲的 Linux x86_64 主机和两份按项目 `release` 配置构建的 Linux 归档。保留两份构建记录、提交号和工具链版本。候选摘要取自已核对的构建记录。请勿运行来源未知的归档。
- 需要启用断言、支持 `tarfile.data_filter` 的 Python 3、`readelf`、`strace`、GNU `/usr/bin/time`、可读的 `/proc`、本地 Node.js 24，以及与 Web 锁文件匹配的 `apps/web/node_modules/typescript`。脚本使用 SDK 的离线编译器，不安装依赖。
- 选择有足够空间、允许执行程序的临时文件系统。每个版本的每条路径都有独立的临时节点、HOME 和模拟客户端目录。关闭自动同步。上游和所有 HTTP 请求仅使用 `127.0.0.1`，无需真实账号、服务地址或凭据。可以在只开放回环的网络命名空间内运行。
- 以下命令在仓库根目录执行。预先令 `CANDIDATE` 指向候选 `.tar.gz`，`CANDIDATE_SHA256` 为由可信构建记录提供的 64 个十六进制字符。基线可按 [R01](../v0.3/baseline.md) 重建。输出必须是新文件。

```sh
umask 077
out=$(mktemp -d "$PWD/target/t01.XXXXXXXX")
export AGENTDROME_NODE_BIN="$(command -v node)"
export TMPDIR="$out"
python3 -B tests/framework/v03/benchmark.py \
  --baseline target/v03-baseline/agentdrome-0.2.1-x86_64-unknown-linux-gnu.tar.gz \
  --candidate "$CANDIDATE" --candidate-sha256 "$CANDIDATE_SHA256" \
  --output "$out/results.json"
```

脚本核对两份归档的 SHA-256、解包文件与根清单，检查 x86_64 ELF 和符号剥离状态，并验证候选的三个静态标记与宿主摘要。符号剥离可以排除常规开发产物，不能证明编译器参数完全相同。构建档位还需依靠可信构建记录确认。执行顺序按路径交替基线先行和候选先行。实验前后检查 CPU 型号、亲和性、内核、工具版本、Node、样本和程序摘要。归档字节数包含压缩容器，安装字节数为解包后所有普通文件长度之和，包含根清单。运行时单列，不把系统安装的 Node 计入归档。

仅调试脚本时，可使用开发目录中的同一批宿主、Web、运行时、Rust 示例和过滤器。下例不运行旧版程序，生成的 `development-only` 报告不用于发行对照。

```sh
python3 -B tests/framework/v03/benchmark.py --dev-bin target/debug/agentdrome \
  --cold 1 --warm 2 --output "$out/smoke.json"
```

## 复核输入

报告的 `environment.inputs` 记录实测过程中加载的测试代码、Python 进程示例、TypeScript SDK、编译器和依赖锁的 SHA-256。计时驱动和 v1 示例可能分别使用两个 Python 解释器，`python` 与 `python_v1` 分开记录版本和程序摘要。运行结束后重新核对整份环境记录，内容变化会阻止输出。复核时同时保留对应提交和源代码归档摘要。

## 计时边界

正式报告每条路径至少 20 个冷样本、100 个热样本。可通过 `--cold` 和 `--warm` 增加次数。使用单调高精度时钟，保留 `samples_ns` 原始纳秒值。P50 和 P95 取排序后第 `ceil(n × p)` 项，以毫秒显示，保留三位小数。不剔除慢样本。冷启动使用新进程，保留已初始化的临时节点和系统文件缓存。

| 字段 | 起点和终点 |
| --- | --- |
| `serve_startup` | 创建宿主进程到原子发布回环端口文件，每 1 毫秒轮询一次。随后检查 Web 可用性或实际发起流式请求。 |
| `fresh_cli` | 启动新 CLI 前到成功解析结果，包含发现、运行时启动与退出。 |
| `resident_http` | 常驻服务预热一次后，复用回环连接，经 `/api/v1/invoke` 发请求并解析响应。 |
| `cold_first_block`、`cold_complete` | 每次重启服务，取得本机授权后发出第一条请求，分别到收齐首块和读到响应结束。 |
| `cold_spawn_to_complete` | 同一冷流从创建宿主开始，含启动和本机授权，直至响应结束。 |
| `warm_first_block`、`warm_complete` | 同一常驻服务预热一条完整流后逐次请求。同一客户端会话在计时前获取一次本机授权，每次请求使用新连接。 |

- `routing-fixed`、`kicker`、`lmfpd` 分别核对 R01 的 `routing.compare`、`kicker.check`、`lmfpd.inspect` 全部输出。固定路由使用该插件独立提供的本机比较能力，包含三种内置算法的计算，不需要给外部探针授权。
- `python-v1` 与 `rust-v1` 分别安装发行包内的 `examples/minimal/python.py` 和 `agentdrome-example-rust`。Python 示例必须逐字节一致，Rust ELF 分别记录摘要。`cordis` 只在候选提供，使用相同清单约束，经 SDK 编译 TypeScript、安装目录包、确认信任并启用。三项都验证 `example.double` 将 21 加倍得到 42，编译与安装不计时。
- `event-filter` 仅绑定未迁移的 `gateway.filter.event`，使用同一套 260 个增量、终态与结束标记，共 262 块。逐条核对响应字节、转发请求和模拟上游调用次数。在整个实验结束后核对每条记录的唯一性、12 个输入与 260 个输出 Token、0.000792 美元费用及总额。包括预热、内存探测和进程计数，默认共 127 条。流式时延包含网关、上游和记账路径中响应结束前的工作。

## 进程与内存

单独用 `strace -D -ff` 跟随宿主的成功 `execve` 和 `execveat`，按 PID 去重，排除宿主。同一 Python 脚本经过 `env` 再执行解释器仍计一个。线程和未执行新程序的短暂 fork 不计。原始跟踪文件随临时节点清理。每个直调项目另行重放同样次数的冷、热调用，逐次核对结果。冷 CLI 的计数包含发现过程，常驻服务的启动和预热计数单列。直调项目在检测到端口发布后再等待 200 毫秒结束启动计数，避免将随启动触发的首轮后台查询混入热调用。

- `extra_processes.resident_http` 保留逐次观测的全部进程。即使关闭自动同步，后台仍会每 4 秒查询一次 `telemetry.destinations`，可能在热调用窗口额外启动进程。
- `resident_provider` 对外部 v1 按安装文件摘要计数，对旧版三个随附程序按原可执行文件名计数，要求每次恰好一个。静态与 Cordis 对整个观测窗口计数，必须全零。三个静态插件的每次冷 CLI 也必须为零。
- 流式路径另跟踪三条完整请求，`filter` 按安装文件摘要逐条核对恰好 262 个过滤器进程。`stream` 同时含网关等其他进程，异步记账可能跨过相邻请求的观测边界。

每项直调另启动三次新 CLI，通过 GNU time 取最高单进程 RSS，记录在 `fresh_cli_peak_kib`。该数值可能来自宿主或其中一个较大的子进程。

热测后从 `/proc` 读取宿主与常驻 Node 的空闲 RSS，核对常驻 PID 未替换。随后在未跟踪的同一服务上另做三次调用，读取各自高水位 `VmHWM`，并遍历所有线程的子进程树，按约 2 毫秒间隔采样 RSS 之和。报告单位为 KiB。采样可能遗漏极短的 ProcessV1 子进程，多个进程的 RSS 也可能重复计算共享页。高水位按进程独立记录，不把不同时间的峰值相加。进程跟踪和内存采样均在时延计时之外。

小样本 P95、端口轮询、调度、页缓存、磁盘和其他主机负载都会影响结果。应结合原始样本与执行顺序判断，必要时以同一组归档重复整轮。
