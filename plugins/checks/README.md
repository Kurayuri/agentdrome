# Codex 额度窗口与模型指纹检查

`kicker` 和 `lmfpd` 是两个可独立启停的本机只读插件。它们只处理本次传入的 JSON，限定应用 `codex` 的 `default` 实例。两者均无插件依赖、回调授权或网络权限。检查过程中不会获取配额、执行外部程序、读写业务文件、发起模型请求或创建调度任务。付费任务需要宿主另外授权和执行。

## 启用和停用

在解压后的发行目录执行 `./agentdrome plugin list`。已列出的插件无需重复安装。若检查器处于停用状态，可按需启用其中一个或两个。省去 `--apply` 可先看变更预览。

```sh
./agentdrome plugin enable kicker --apply
./agentdrome plugin enable lmfpd --apply
```

需要停用某一项时使用 `./agentdrome plugin disable kicker --apply` 或 `./agentdrome plugin disable lmfpd --apply`。开发宿主尚未内置检查器时，可以先核对可执行文件及校验值，再对缺少的那一项执行 `./agentdrome plugin install ./agentdrome-kicker --trust` 或 `./agentdrome plugin install ./agentdrome-lmfpd --trust`，随后启用。

## 检查订阅窗口

时间均为 Unix 秒。下面是合成观测，`now` 由调用方提供，便于离线复查。实际调度时必须传入当前时间和同一配额池、同一绑定的最新成功观测。

```sh
./agentdrome --json invoke kicker.check --app codex --input - <<'JSON'
{
  "now": 1000,
  "observed_at": 950,
  "previous": [],
  "metrics": [
    {"key":"codex.primary","label":"Codex primary","percent":0,"reset_at":5000},
    {"key":"codex.secondary","label":"Codex secondary","percent":1.5,"reset_at":9000}
  ]
}
JSON
```

示例的 `candidates` 只有 `codex.primary`，`windows` 包含两个窗口。两者均只返回 `key` 和 `reset_at`。下一次应把上次核对后的完整 `windows` 作为 `previous` 传入。输入不完整或检查失败时保留上次有效记录。

- 每次提供 1 至 128 个 Codex 订阅窗口，键为采集器的 `<limitId>.primary` 或 `<limitId>.secondary`。观测不能晚于检查时间，最多相隔 300 秒。每个窗口须有 0 至 100 的明确已用百分比和晚于检查时间的重置时间。
- 首次发现或重置时间向前推进超过容差，且已用百分比恰好为零，才列入候选。已有窗口从非零回到零不会单独触发。容差 `tolerance_seconds` 默认为 60，允许 0 至 3600。容差内沿用最初的重置时间，避免每轮微调导致基准漂移。
- 重复键、计费余额、缺少百分比、仍有效的旧窗口漏报、重置时间超容差回退等情况会拒绝整个观测。
- 插件不保存执行历史。候选本身不能证明任务尚未执行。宿主仍需按目标、窗口和授权记录持久去重，并独立核对频率和成本限制。

## 判读已有指纹报告

优先移除样本文本、提示词、日志、路径和凭据，仅保留完成标记、分析结果及计数。下面的合成报告会返回 `match`。

```sh
./agentdrome --json invoke lmfpd.inspect --app codex --input - <<'JSON'
{
  "requested_model":"test-a",
  "report":{
    "schema":"fpd-detection-v1",
    "request":{"model":"test-a","count":1},
    "rounds":[{
      "samples":[{"state":"complete"}],
      "analysis":{
        "used_outputs":1,
        "prediction":"test-a",
        "probability":0.93,
        "probability_status":"reference_calibrated",
        "results":[{"model":"test-a","probability":0.93}]
      }
    }]
  }
}
JSON
```

- 对 `fpd-detection-v1`，要求 `request.model` 与 `requested_model` 完全一致。若使用 `fpd-detection-batch-v1`，会从 `results` 中仅选取唯一符合条件的单次报告。批次最多 128 条，单次最多 128 轮，每轮最多 1024 个样本和 1024 个排名条目。
- 每轮须有成功的 `samples` 或非空 `outputs`，以及正整数 `analysis.used_outputs`。单次报告省略 `rounds` 时需在顶层提供采样证据及 `analysis`。已声明的轮数和样本计数须与实际一致。
- 默认预期请求的模型，可用 `expected_models` 提供最多 32 个明确接受的模型标识。匹配时忽略大小写。只有预测名和第一名展示名相互印证，且以预测标识开头时，才识别同系列斜线别名。
- 预测模型和校准概率必须与排名第一项相符。`min_confidence` 默认 0.8，范围 0 至 1。相同模型达到阈值的票数须超过总轮数的一半，它在全部获胜轮次中的平均概率也须达到阈值。
- 结果为 `match`、`mismatch` 或 `inconclusive`。只有每轮采样成功且均明确给出 `not_model`，才以该原因为不匹配。平票、低置信度、取消、混合的模型与非模型结论、缺失证据和不兼容报告均无法得出结论。指纹结果取决于输入报告，不能单独证明实际服务端模型身份。

检查结果只包含固定状态和原因、经过校验的模型标识、校准概率、投票和轮次计数，以及 `network:false`。无法判断时 `predicted_model` 为空。

## 离线验证

在仓库根目录执行以下命令。进程与宿主回归使用临时目录和合成记录。

```sh
cargo test --offline --locked -j 5 -p agentdrome-checks
cargo build --offline --locked -j 5 --workspace --bins
python3 -B tests/framework/checks.py
```
