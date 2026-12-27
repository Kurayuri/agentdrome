# 离线计价与历史补价

新建数据目录默认使用 `litellm`。从 0.1.1 升级的节点沿用原有绑定，旧节点没有显式选择时保留手工插件 `pricing`。报价只读本地数据。新报价和补价均为美元估算，实际账单仍以供应商为准。

| 插件 ID | 匹配与缺价处理 |
| --- | --- |
| `pricing` | 0.1.1 手工表，精确匹配模型与档位，缺价保留未知 |
| `litellm` | 内置目录、手工覆盖、显式别名和倍率，缺价保留未知 |
| `price-rules` | 独立候选。在精确匹配后增加前缀和通配符映射 |
| `price-fallback` | 独立候选。档位没有完整报价时，用同模型的基础单价估算并标记 `base_fallback` |

各实现只读写自己的私有目录。`pricing.list`、`pricing.save`、`pricing.quote` 全局绑定到同一实现。目录插件的准备操作以自身 ID 为前缀，切换前可先查看、迁入、试算。Web 在本机的“插件 → 能力与权限”下提供相同表单，绑定在“切换实现”中预览。

## 从手工表迁入

先备份私有状态。以下命令从发行目录执行。写操作默认预览，核实后方可执行带 `--apply` 的版本。服务运行时也可用 `./agentdrome confirm <operation_id>` 确认刚才的预演。导入只通过宿主调用当前实现的 `pricing.list`。同名项会覆盖目标里的旧值，其他项保留。预览后任一端的手工表变化都会令确认失效。

```sh
./agentdrome invoke pricing.list
./agentdrome invoke litellm.catalog --input '{"model":"gpt-5.4"}'
./agentdrome invoke litellm.import
./agentdrome invoke litellm.import --apply
./agentdrome invoke litellm.compare --input '{"records":[{"id":"sample","app":"codex","at":1,"model":"gpt-5.4","provider":"p","input":3,"output":2,"source":"fixture"}]}'
./agentdrome plugin bind pricing.quote litellm
./agentdrome plugin bind pricing.quote litellm --apply
```

预览会显示 `source_plugin` 与 `target_plugin`。若 `same_implementation` 为真，当前已经绑定目标插件，重复迁入不会写入数据。导入和试算不会更改绑定。只有数据核对通过才切换。切回原手工表可用 `./agentdrome plugin bind pricing.quote pricing --apply`。切换之后新增的覆盖项保留在各自插件中。

## 更新与回退

内置 4,472 个文本模型的 [LiteLLM 价格数据](data/NOTICE) 来自 2026-11-19 的快照。目录标识采用 SHA-256。内置版本以原始种子为准，更新版本以来源和规范化费率为准。查看 `litellm.catalog` 可核对当前、暂存和上一个版本。

```sh
./agentdrome invoke litellm.refresh
./agentdrome invoke litellm.refresh --apply
./agentdrome invoke litellm.catalog --input '{"source":"staged","model":"gpt-5.4"}'
./agentdrome invoke litellm.compare --input '{"source":"staged","records":[{"id":"sample","app":"codex","at":1,"model":"gpt-5.4","provider":"p","input":3,"output":2,"source":"fixture"}]}'
./agentdrome invoke litellm.update --input '{"source":"staged"}'
./agentdrome invoke litellm.update --input '{"source":"staged"}' --apply
```

只有确认 `refresh` 才会通过 HTTPS 获取 [LiteLLM 公共目录](https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json)。下载限制为 32 MiB 和 25 秒。校验后仅替换暂存版本。下载或校验失败保留原目录，先查看返回的状态，避免发布旧候选。`update` 核对增删和变更数量，通过临时文件写入、回读、摘要验证和原子替换发布。使用 `source=previous` 回退上次目录，或用 `source=seed` 恢复内置版本。当前目录损坏时优先读取上次有效版本，再退回内置种子，`warning` 会标明异常。

在 Web 的「插件 → 能力与权限」中选择「查看目录与计价规则」或「按本插件试算」。两者都可指定 `active`、`staged`、`previous` 或 `seed`。模型查询中的 `support` 标明目录是否精确命中、别名或规则解析结果、手工覆盖以及基础价可用性。档位和缓存费用还需按实际请求试算。更新预览给出增删及变更数量，并列出最多 20 个示例。

可将 `telemetry.history` 输出中的 `records` 数组粘贴到试算输入，最多 256 条。试算会重新计算明细副本，用 `comparisons` 列出原价和候选价，并跳过日汇总。试算使用当前手工覆盖及规则，全程不改账本。只要指定了完整手工表 `rates` 就不使用目录，此时不能再指定其他目录版本。

离线更新可通过 `./agentdrome invoke litellm.update --input -` 从标准输入传入 `{"source":"inline","models":{...}}`。其中 `models` 是整份 LiteLLM 字典，键为模型名，每个条目至少提供 `litellm_provider`、`input_cost_per_token`、`output_cost_per_token`。原目录中的其他模型会被移除。单价按**每 Token 美元**填写，可用十进制字符串保留精度。内置和导入数据只提取文本费率，不对图像、音频或按缓存寿命计价。

## 手工覆盖与计价依据

```sh
./agentdrome invoke pricing.save --input '{"model":"demo","input":"1","output":"4","cache_read":"0","cache_write":"2"}'
./agentdrome invoke litellm.unoverride --input '{"model":"demo"}'
./agentdrome invoke litellm.configure --input '{"aliases":{"lab-model":"demo"},"provider_multipliers":{"p":"1.2"},"tier_multipliers":{"demo@fast":"2"}}'
```

这些示例只预览变更。手工覆盖与 `quote_v2.rates` 使用**每百万 Token 美元**。手工单价最多 12 位小数，金额最多 18 位。设置时省略缓存单价表示未知，免费须填 `"0"`。倍率按十进制字符串填写。每个提交的规则组完整替换，省略则保留。模型名内部的 `@` 在费率键和倍率键中写成 `@@`，在 `pricing.save` 和 `litellm.unoverride` 中使用原始模型名。直接试算时可传 `rates` 指定一份完整手工表，这次试算会忽略目录和本机配置。

- 优先采用显式 `pricing_model`，其次用响应模型，最后用明细中的 `model`。别名只应用一次。原始模型、服务等级和 Token 计数不改写。
- 服务等级优先采用响应值。只有请求证据时，`tier_source` 会显示 `request`。默认、`standard`、`auto` 使用基础价。先查相应档位的手工覆盖，再查目录。非 Anthropic 模型没有独立 Fast 价时按 Priority 查找。显式档位价优先于档位倍率，两者不会叠加。没有显式档位价时，可用配置倍率或 Anthropic 的 Fast 系数。供应商倍率独立应用一次，优先按历史 `provider_ref` 匹配。
- 上下文为未缓存输入、缓存读和缓存写之和。严格超过门槛才使用长上下文单价。优先选档位和门槛同时匹配的价格。缺少组合价时，以该分项的短上下文档位价和基础价之比调整长上下文基础价。短上下文基础价为零时无法得到倍率，即使两项短价都是零也保留未知。显式的零价仍然有效。
- Grok Build 的 `grok_session` 是按提示词和模型合计的用量。合计可能跨过单次调用的价格门槛。只要用到的分项在任一可能区间变价，就保留 `unknown` 和 `quote_v2.reason=aggregate_context_unknown`。若只有未用的分项变价，或跨过门槛后单价仍相同，按恒定单价估算，规则标注 `group_linear`，不填未使用且有变化的单价。
- 目录报价算法版本 4 按分项检查各区间和零价倍率，纯手工表仍为版本 2。版本戳按完整价表生成，同一目录的所有新报价使用相同算法版本。计量数据格式仍是 v2。已有报价、明细金额与待传批次不会因此变化。升级期间遇到价格版本变化时，正在进行的采集器切换核对需从头预演。
- `quote_v2.version` 同时标识策略、算法版本、目录及覆盖和规则摘要。`rule` 记录匹配方式、有效价类及门槛。`components` 的四项金额各为对应计数乘以 `rates` 单价、`tier_multiplier` 和 `provider_multiplier`，再除以一百万。合计须与 `cost_usd` 一致。
- 缺计数、缺模型、缺档位、缺分项价和无法精确表示的金额会分别记录 `reason`。没有观测到 Token 的请求即使遇到零单价，也不生成零金额。

候选策略随发行包提供，可先在本机安装可信程序。例如启用前缀规则并准备覆盖项。

```sh
./agentdrome plugin install ./agentdrome-price-rules --trust --allow pricing.list
./agentdrome plugin enable price-rules --apply
./agentdrome invoke price-rules.import
./agentdrome invoke price-rules.configure --input '{"patterns":[{"kind":"prefix","pattern":"demo","model":"demo"},{"kind":"glob","pattern":"lab-?*","model":"demo"}]}'
```

核对并确认配置后，使用相同输入对照 `price-rules.compare` 与 `litellm.compare`，再绑定 `pricing.quote`。前缀只匹配完整名称或连字符边界，更长的前缀优先。通配符支持 `*` 和 `?`，非通配字符更多者优先，优先级相同时选配置中的第一条。基础价回退候选 `price-fallback` 的安装和试算流程相同。各候选的目录、倍率和覆盖项相互独立，比较前请核对版本。

## 历史补价

```sh
./agentdrome invoke telemetry.reprice --input '{"channel":"sessions","app":"codex","limit":100,"offset":0}'
./agentdrome invoke telemetry.history --input '{"channel":"sessions","app":"codex","limit":100}'
```

补价按同条件的 [账本历史](../telemetry/README.md) 逐页处理，每页最多 500 行。`skipped` 显示已定价、未测量和日汇总的跳过数量。`changes` 列出这页能补齐的项目，`estimated_usd` 是拟新增的估算金额。核对后确认该页，再按 `next_offset` 查看后续页。确认时重新检查账本版本、原始记录和完整报价，任一变化都要求重新预览。已有金额包括明确零价保持不变。补价只更新执行操作的这一份账本，不重传模型请求，不修改其他节点的副本。中心需要单独补价。网关与会话应分别选择 `gateway` 和 `sessions` 通道。

## 迁移并切换完整价目表

公开的 `litellm.import` 只处理手工费率合并。需要整体迁移时，先备份源和目标的私有目录。目标插件必须停用，源保持启用。以下以已启用的 `litellm` 迁入新安装的 `price-rules` 为例。若已安装，请跳过安装步骤。

```sh
./agentdrome plugin install ./agentdrome-price-rules --trust --allow pricing.list
./agentdrome plugin replace litellm price-rules --group pricing
./agentdrome plugin replace litellm price-rules --group pricing --apply --expect "$PRICE_PLAN"
```

执行最后一条命令前，将预览中的 `plan_sha256` 存到环境变量 `PRICE_PLAN`。来源和目标任一改变都应重新预览。目标非空时必须另加 `--overwrite`。先核对 `source_summary`、`destination_summary` 的策略、目录版本、覆盖项数量和规则计数，以及 `incompatible` 缺失能力清单。记录条数包括目录和规则的分块，实际费率条数看 `manual_rates`。

- 迁移保留手工单价、别名、倍率、图案匹配规则及当前、暂存、回退目录。只使用内置种子时无需复制种子内容。目标无法表达源配置时拒绝切换，例如已有本地目录或倍率时不能迁为纯手工，前缀和通配符规则不能迁入精确实现。
- 目标的计价行为由目标插件决定。手工实现只读取手工表，目录实现会为没有覆盖项的模型查找目录价格，`price-fallback` 对缺价档位使用基础价。规则插件未配置图案时与严格目录采用同一有效报价版本。切换不会对历史账目重新计价。
- 宿主使用私有分页协议将数据写入目标暂存目录，独立读取并核对全部记录后才同时切换三个计价能力。原文件保留。首次完整迁入后插件通过 `pricing-generation.json` 定位生效目录。
- 如果中途退出，先检查当前的 `pricing.list` 和绑定。仍在原实现时可重新预演并重试。目标已有写入时重新核对覆盖提示。切换后若新实现已有新增写入，交换来源与目标再迁移回去，可以保留这些改动。
