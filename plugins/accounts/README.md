# 本机账号、CLI 实例与选择建议

本文的节点操作以 Linux 为例。Windows 账号插件使用 [DPAPI](../../docs/framework/platforms.md#windows-账号库主密钥)，macOS 使用[当前用户钥匙串](../../docs/framework/macos.md#keychain)。使用前先核对当前发行包可用的能力，诊断包不提供账号操作。

「账号」页可按名称、应用、分组和标签筛选，进入「账号与实例」后按应用检查本机账号、配置受管启动或查看建议。账号目录默认由全局的 `accounts` 插件保管，启动配置保存在各应用自己的原生适配器中。所有操作继续使用已有账号 ID，旧版目录无需重建。

已有目录可按[交接本机账号库](../../docs/framework/account-transfer.md)切换到随附的 `accounts-reauth` 并反向迁回。两个实现分别保管本机密钥。每次交接后逐个补录 API Key，原生身份继续由对应客户端核实。编辑已有账号时可用 `if_revision` 限定原修订，省略 `nodes`、`group` 和 `tags` 时保留当前范围。

`account.save` 和 `provider.save` 的输入清单通过 `x-native-apps` 列出当前构建支持的应用。原生登录只支持本机托管。只有支持直连 API 的应用才能创建中心托管的 API 账号并授权给节点。账号列表和供应商列表仍是公开元数据，跨机查看目录不会获得登录或调用权限。

普通构建不包含 `demo-cli`。启用 `agentdrome-native-spec/example` 的测试构建只允许为它创建 `kind=native`、`custody=local` 的账号。导入公开配置后状态为 `login_required`，须在本机单独核实身份。

## 分组与检查

```sh
agentdrome invoke account.save --input '{"name":"Work","app":"codex","kind":"native","custody":"local","group":"Team","tags":["dev","work"]}'
agentdrome invoke account.list --input '{"group":"Team","tag":"work","query":"wo"}'
agentdrome invoke account.check --app codex --input '{"ids":["ACCOUNT_ID","OTHER_ID"]}'
```

保存先预览，在相同命令上加 `--apply` 确认。示例中的 ID 和目录需要替换成本机值。API 密钥请在本机表单输入或用 `--input -` 从标准输入提交。分组和标签随账号的公开元数据展示，请勿放入凭据、令牌或其他私密内容。

- 分组、标签可选，支持最多 32 个不同标签。编辑时省略 `group`、`tags` 或 `nodes` 会保留已有值。分别传空字符串、空数组和空数组可清除。API 密钥仍使用旧有的留空保留规则。
- `account.check` 每次选择同一应用的 1 至 32 个账号，仅在本机使用。API 账号的 `ready` 代表已有密钥登记，实际可用性需单独执行供应商检查。Codex 只有在该账号的独立目录里，已运行的客户端和本机登录标识一致时才标为已核实。不请求令牌刷新、配额或模型生成。无对应 daemon、身份不符或 AGY 钥匙串共享时无法证明指定登录。
- 默认登录诊断与账号核对是两种视角。`agentdrome invoke account.status --app codex` 查看默认客户端，`account.login` 可指定 `account_id` 查看官方登录指引。选择一个账号目录不会把当前登录复制给它。

## 本机官方登录与核实

在「账号与供应商」的「原生登录」中打开默认客户端的「登录指引」，或在「托管账号」表中选择一个本机原生账号的「登录指引」。先核对目标节点和账号，再到目标节点的终端执行返回的命令。浏览器授权或输入授权码都在官方客户端完成。回到该节点的控制台，点击「我已完成，核实登录」。不要把密钥、授权码或登录链接粘贴到 Agentdrome。

```sh
agentdrome invoke account.login --app codex
agentdrome invoke account.verify --app codex
agentdrome invoke account.login --app agy --input '{"account_id":"ACCOUNT_ID"}'
agentdrome invoke account.verify --app agy --input '{"account_id":"ACCOUNT_ID","account_revision":4}'
```

把示例中的账号 ID 和修订号换成登录指引返回的 `account_id` 与 `account_revision`。两种应用都支持默认与受管两种范围。查看指引不会自动登录。使用自定义配置目录时，请确保目标终端与目标节点服务使用相同的客户端配置。配对节点可以查看指引，核实操作仅限目标节点本机的 `default` 实例。桌面端请在应用内单独确认。

- `login_status` 表示客户端报告的登录状态。省略账号时，`status=authenticated` 表示默认客户端已登录，`verified` 仍为 `false`。本机状态无法保证下一次上游请求成功。
- [Codex 官方登录](https://developers.openai.com/codex/auth/)使用 `codex login`。受管账号在独立的 `CODEX_HOME` 中执行登录。核实时通过已运行的 [app-server](https://developers.openai.com/codex/app-server/) 调用 `account/read`，显式传入 `refreshToken=false`。只有受管目录内服务报告的工作区和该目录保存的工作区一致，才返回 `status=verified`。此结果不证明任意昵称、邮箱或个人身份。仅有 `codex login status` 成功、服务未运行或工作区不一致时均无法核实受管账号。
- [AGY 官方 CLI](https://antigravity.google/docs/cli/reference/) 在支持的版本上使用 `agy login --status` 检查登录。系统钥匙串可能共享，即使 `login_status=authenticated`，指定账号也只能得到 `status=unverified`。须在客户端核对实际身份。旧版无此命令时显示未知。
- `signed_out` 或 `auth_expired` 时按指引重新登录并再次核实。`login_mismatch` 表示本机记录和运行中客户端有分歧，应先核对目标实例。`binding_changed` 或 `binding_missing` 时刷新账号列表并重新选择。检查期间发生编辑或删除也会使旧结果失效。失败不会清空配置、自动重试、切换默认登录或启动服务。
- 这两个适配器按节点独立登录，不转交登录材料或提供跨节点短期委托。测试使用 `tests/framework/login_verification.py` 中的临时模拟客户端与回环节点，未验证真实上游授权。

## 一次启动与持久选择

```sh
agentdrome invoke instance.save --app codex --input '{"name":"Review","account_id":"ACCOUNT_ID","project":"/absolute/project","args":["--model","MODEL","--sandbox","read-only"]}'
agentdrome invoke instance.list --app codex
agentdrome launch codex --instance INSTANCE_ID
agentdrome invoke instance.remove --app codex --input '{"id":"INSTANCE_ID"}'
```

`instance.save` 可带已有实例的 `id` 做整项编辑。省略项目时沿用终端当前目录，省略启动参数时使用客户端默认值。配置按应用保存在本机受管目录，最多 256 个实例。保存只写配置，不创建客户端登录、启动客户端或修改项目。参数按数组逐项传递，不执行 Shell。项目必须为已有真实绝对目录，启动前再次核对设备号、inode 和路径。目录搬迁或换成同名新目录后请复核并重新保存。

- [Codex CLI](https://developers.openai.com/codex/cli/reference/) 支持在实例中保存 `--model MODEL`、`--no-alt-screen` 与 `--sandbox read-only`。
- [Antigravity CLI](https://antigravity.google/docs/cli/reference/) 支持保存 `--model MODEL`、`--effort low|medium|high` 与 `--sandbox`。请核实所选模型和本机版本支持的选项。
- 同一原生账号的多个实例共用账号目录，各自选择项目和启动参数。采集按实际账号目录归属，不根据当前实例名称反推过去会话。不同 AGY 目录仍可能共用系统钥匙串。经对照 CC Switch 本地分支的全局切换方案，此处只保留客户端的官方登录路径，不读写系统钥匙串中的登录副本或强制切号。
- `launch --instance` 只用于这一次显式启动，不能与 `--account` 或额外参数同用。旧版 `launch APP --account ACCOUNT_ID` 命令仍有效。删除实例、账号缺失和 CLI 退出失败都不会覆盖历史选择。缺少实例或账号时会停止，避免换成默认登录。删除实例只删除启动配置，保留项目、账号和会话。
- 不指定实例或账号的 `launch APP` 沿用原有受管选择。需要修改下一次启动选择或 Codex 新线程默认路由时，在[供应商](../providers/README.md)页面单独预览和启用。已有任务及桌面不会因启动配置或建议被中断。

## 按应用选择建议插件

默认安装 `account-manual`，只列出可手选的本机原生账号。发行包另外提供 `agentdrome-account-threshold` 和 `agentdrome-account-health`。它们是独立二进制，使用相同的本机只读能力 `account.suggest`。可先在发行目录核对二进制和校验值，再安装需要的策略。下例假设在解压目录执行，按需替换路径。

```sh
agentdrome plugin install ./agentdrome-account-threshold --trust
agentdrome plugin enable account-threshold --apply
agentdrome plugin bind account.suggest account-threshold --app codex --instance default --apply
agentdrome plugin bind account.suggest account-manual --app agy --instance default --apply
agentdrome invoke account.suggest --app codex --input '{"min_remaining":20,"max_age_seconds":3600}'
```

多个实现同时启用时，未明确绑定的应用需要用户手选策略。在控制台的「插件与绑定」页按应用选择，也可使用上面的绑定命令。切回手选时把对应应用重新绑定到 `account-manual`。启用健康优先的方法相同，插件 ID 为 `account-health`。绑定写操作可先省略 `--apply` 预览。

- `account.suggest` 可使用 `ids`、`group`、`tag` 限定候选。额度阈值按所有有效窗口中最低的剩余比例降序排列，默认最低 20%。健康优先按最近成功时间降序排列，时间相同时优先剩余更多的账号。
- 两个策略只读本机目录、`quota.targets` 与 `telemetry.quota_status`。候选必须有核实的本机登录、对应节点和应用的同一目标修订、同一额度池及有效成功样本。最新查询失败、额度用尽、已过重置时刻、无法计算百分比或样本过期时不推荐。时效默认 3600 秒，可选 60 至 86400 秒。多个供应商指向同一原生账号时不累加额度。
- 返回的 `recommended_account_id` 可为空。建议不会自动刷新配额、变更全局登录、修改下一次启动或执行任何切换。AGY 指定账号缺少独立登录证明时保留手选，需在官方客户端自行核实。
- 交互参考 [Cockpit Tools 多账号和实例管理](https://github.com/jlcodes99/cockpit-tools/blob/c3f2a914fabe468b95eba647b4ea113cc76ab356/README.md)。源码中的 `tests/framework/managed_instances.py` 使用临时目录、模拟 CLI、Unix 套接字和合成配额测试，未触及真实账号。

## 中心授权与审计

在中心本机的「账号」页查看「中心授权」。每个中心托管的 API 账号列出关联供应商、模型和各节点的授权期限。配对状态来自本机设备列表。页面会随控制台读请求刷新，未来七天内到期和已经过期的授权会单独提示。到期判断由中心在发布供应商和每次接受新网关请求时直接完成，不依赖页面刷新。

```sh
agentdrome nodes
agentdrome invoke account.topology
agentdrome invoke account.assign --input '{"action":"grant","ids":["ACCOUNT_A","ACCOUNT_B"],"nodes":["NODE_A","NODE_B"],"expires_at":1893456000}'
agentdrome invoke account.assign --input '{"action":"revoke","ids":["ACCOUNT_A"],"nodes":["NODE_A"]}'
agentdrome invoke assignment.history --input '{"account_id":"ACCOUNT_A","limit":20}'
```

- 账号和节点分别最多选择 32 个。操作会应用于每个账号与每个节点的组合，覆盖该账号关联的所有供应商，包括今后关联的新供应商。先核对预览，再添加 `--apply`。新增授权仅限已配对节点。撤权也可移除不再连接的旧节点。
- 授权时 `expires_at` 为未来的 Unix 秒，Web 表单使用浏览器本地时间。省略表示长期授权，包含对原来有限期授权的调整。仅修改账号资料时保留仍列在该账号下的授权期限。新设期限已过或账号、供应商版本与预览不符时，批次整体停止。
- 授权只保存在中心。节点离线时不排队下发控制命令。撤销或过期后，新网关请求即使携带此前有效的中继凭据也会被拒绝。已接受的请求不会因授权变更而强制中断。供应商目录不可用时仍可撤销授权。
- 授权变更与账号修订在同一数据库事务中记录。审计包含操作中心、账号、目标节点、动作、前后期限和修订，未存储密钥。支持按 `account_id` 与 `node` 筛选，下一页传入上一页最后一个事件的 `id` 作为 `before`。重复提交相同授权没有新的变更记录。旧数据保留原有长期授权，启用此功能前的操作不会补造审计。
- 本机托管账号和原生登录不会通过此机制向设备分发。设备视角参考 [Auth Hub](https://github.com/Rain-Swift/auth-hub/blob/bf91834457c4ed557dc9fe32c65fb4c32d499d53/README.md)。源码中的 `tests/framework/assignment_topology.py` 使用临时中心、配对节点与模拟上游完成回归。
