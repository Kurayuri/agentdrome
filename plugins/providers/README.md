# 供应商、预设和模型目录

此包提供三个常用入口。`providers` 管理全局供应商目录与历史，`presets` 提供本地表单预设，`models` 管理模型发现与别名。后两者不参与实际路由。原生应用插件负责将供应商选择应用到客户端。另有默认不注册的同契约验证程序 `providers-alt`，可用来演练目录迁移。

在 Web 的「账号」页可查找、排序和编辑供应商。「供应商工具」提供预设、复用、模型、清单和恢复操作。跨节点只能看到对外公开的读能力。供应商编辑、备份、清单传输与模型请求均在持有配置的本机操作。

`provider.save` 与 `account.save` 共用输入清单的 `x-native-apps`。其中 `app` 标明应用，`native` 表示能否使用原生登录，`direct` 是直连协议或 `null`，`proxy_only` 列出仅支持本机代理的协议。原生供应商须将地址留空，不能启用余额查询。导入、恢复和迁移时仍会根据当前构建和账号托管位置复核。

## 命令行

先执行预览，核对变更后再在相同命令上添加 `--apply`。通过 Web 确认时，预览对应一次确认。两种方式都会在执行前复核相关账号和供应商的版本。下面的标识均需换成本机目录实际返回的值。示例中的地址仅说明清单格式。

```sh
agentdrome invoke provider.presets
agentdrome invoke provider.list --input '{"query":"demo","sort":"name","descending":false}'
agentdrome invoke provider.copy --input '{"id":"SOURCE","account_id":"DESTINATION","model":"other-model"}'
agentdrome invoke provider.export --input '{"ids":["SOURCE","OTHER"]}'
agentdrome invoke provider.import --input '{"schema":1,"records":[{"name":"Demo","app":"codex","protocol":"responses","model":"example","base_url":"https://example.invalid/v1"}]}'
agentdrome invoke provider.history --input '{"id":"SOURCE"}'
agentdrome invoke provider.revert --input '{"id":"SOURCE","revision":1}'
```

- 预设只填写应用、协议、名称与公开地址。选择账号并填写模型后仍需保存和单独启用。`provider.list` 可按原始顺序、名称、应用、模型或版本排序。
- 复用须明确指定目标账号。目标应用支持原协议时保留它，否则 API 配置改用目标的直连协议。Codex 的直连协议是 Responses，AGY 的是 Gemini。目标仅支持原生登录时无法复用 API 配置。跨应用时默认沿用原地址，请核实地址与模型是否支持目标协议。复用不携带密钥或余额查询设置。
- 导出结果的 `result` 即可作为 `provider.import` 的输入。只允许 1 至 100 个本机维护的配置。清单仅含示例中的五个公开字段，请勿在公开名称、模型 ID 或地址路径内放置敏感信息。凭据、余额设置、账号标识、授权节点、选择与备份不随清单传输。
- 导入按规范化内容识别重复项，只添加待授权的本机账号和供应商。重试会跳过已有项和已删除的同一导入标识。原生账号需由用户通过客户端登录，API 账号需本机补录密钥。不会自动启用。
- 修改与删除时在同一数据库事务保留上个版本。`provider.revert` 用历史公开配置生成新版本，保留当前密钥并重新检查账号。原账号已删除时请先创建新配置。历史备份始于此功能启用后，旧库可直接读取。

## 在本机更换目录实现

在同一宿主上更换目录实现时，通过私有的 `provider.snapshot` 和 `provider.restore` 保留现有供应商 ID、顺序、余额选项、修订、节点分配来源、历史版本与删除标记。账号引用只保留标识。快照不包含账号密钥、密钥库、账号授权名单或客户端登录信息。迁移不会替换账号实现、重写应用选择、请求模型或调用余额接口。

以下命令以验证程序为例。先备份两个目录的私有状态。新程序安装后保持停用，在确认可信来源后才能授予运行时的账号导入和授权读取能力。迁移本身只用 `account.list` 检查生效中的本机账号引用。

```sh
agentdrome plugin install ./agentdrome-providers-alt --trust --allow account.import --allow account.resolve
agentdrome plugin replace providers providers-alt --group providers
```

核对预演中的供应商、历史、分配和删除数量，以及缺少的授权或不兼容项。把 `plan_sha256` 存到环境变量 `PROVIDER_PLAN`，再执行确认命令。

```sh
agentdrome plugin replace providers providers-alt --group providers --expect "$PROVIDER_PLAN" --apply
agentdrome invoke provider.list
agentdrome invoke provider.history
```

非空目标另需 `--overwrite`。恢复发生在停用目标的 SQLite 事务中，先检查账号所有权和各版记录，再逐条回读。宿主完成独立核对后才切换绑定。中断时核实当前绑定，从头预演即可重试。切换后已有新增写入时，交换来源与目标，再预演和确认反向迁移。历史中已删除的账号引用可保留，恢复对应版本仍要通过账号校验。不同中心签发的旧节点分配不会因此获得当前中心的授权。

## 按应用启用和恢复

```sh
agentdrome invoke provider.activate --app codex --input '{"provider_id":"SOURCE"}'
agentdrome invoke provider.selection --app codex
agentdrome invoke provider.rollback --app codex --input '{"id":"BACKUP_ID"}'
agentdrome invoke provider.deactivate --app agy
```

适配器将备份写入私有目录并回读校验。`provider.selection` 显示当前受管指针和最近 100 个备份的公开摘要。`selection_matches` 只检查指针，恢复前还会检查客户端和目录。备份可保留在失败的写入之前，发现指针或受管字段与备份的预期状态不一致时会拒绝覆盖。回滚本身也会生成一份备份。不能读取的备份计入 `unreadable`。

- Codex Responses 使用运行中 app-server 的用户层、文件版本以及 `config/batchWrite`。只修改受管定义、默认模型和默认路由，由客户端处理其余设置和注释。回读验证后适用于新线程。备份仅包含这三处的必要值，定义只能使用受管的凭据助手。恢复前若用户自行改动受管设置、目标配置层或供应商版本，操作会停止。已有 MCP 等无关字段不纳入差异或回滚。
- Codex 原生账号、AGY 原生账号与 Gemini API 的选择影响下一次未另选账号的受管 CLI。Gemini API 各配置版本使用独立目录，已有设置只校验，保留用户编辑。AGY 系统钥匙串仍可能共享。客户端登录、桌面、SSH Hub 和运行中任务保持原状。
- `provider.deactivate` 只清除受管指针。恢复写入 Codex 新线程的默认路由需使用对应的 `provider.rollback`。恢复目录历史后，原版本的受管指针不会自动绑定新版本，请核对后重新启用。

## 检查和发现模型

```sh
agentdrome invoke provider.probe --input '{"provider_id":"SOURCE"}'
agentdrome invoke model.discover --input '{"provider_id":"SOURCE"}'
agentdrome invoke model.list --input '{"query":"example","offset":0,"limit":20}'
agentdrome invoke model.alias --input '{"provider_id":"SOURCE","model_id":"upstream-id","alias":"example"}'
```

`model.list` 读取配置与本地缓存。连通性检查和发现模型都需另行预览、确认。只在密钥托管端向用户核对过的地址提交授权的 GET 请求，支持 HTTPS 或回环 HTTP。Responses 查询地址末尾的 `/models`，Gemini 默认查询 `/v1beta/models`，已指定版本时保留该版本。不会跟随重定向、发起生成请求或尝试其它账号。原生订阅和分配到节点的中心配置不提供此请求。

检查只验证列表首个响应。发现最多读取 16 页、合计 2 MiB、5000 个模型，完成后复核授权和版本再更新缓存。网络失败、过期或格式错误时保留之前已验证的同版本缓存。改变供应商或账号版本后重新发现，目录仍显示当前配置的模型。

别名按供应商、账号、协议、地址和原始模型 ID 保存，留空清除。目录总是返回原始 ID、协议、供应商、已声明能力与来源。同名分组 `members` 包含当前页成员，`total` 统计筛选后跨页的数量。别名不影响实际调用、计价或故障转移。

## 参考与验证

设计参考 [CC Switch 供应商管理](https://github.com/farion1231/cc-switch/blob/72f99b7423a17719f4858f45b7c9fa30c69e5542/README_ZH.md) 与 [magpie 模型目录](https://github.com/yetone/magpie/blob/b6e9a97a66e4721fb4aaee7aca2a583949a5d7e5/docs/reference.md)。源码中的集成用例 `tests/framework/provider_tools.py`  使用临时目录、本机模拟 app-server 和回环模型列表服务，界面用例 `apps/web/test/providers.test.tsx`  验证按需请求、恢复标识和导入前校验。真实客户端版本对注释的序列化行为由客户端自身决定。
