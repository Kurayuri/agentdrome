# 交接本机账号库

0.2.0 起，账号、已删除的账号 ID、节点授权、失效时间和授权审计一起迁移。供应商和受管实例仍按相同的账号 ID 引用它们。**所有 API 账号在切换后都需要重新录入密钥，反向切回也一样。** 请预留无法使用这些账号发起新请求的维护时间，先完成当前请求。

## 开始之前

- 在保管账号的主机上操作。中心托管账号只在中心处理。先按[分批升级与恢复](upgrade-0.2.md)停机备份整个私有目录，使用同一套宿主和插件程序。不要启动同一身份的第二个联网副本。
- 原库保留在自己的私有目录，切换成功后停用。目标使用自己的 `vault.key`。快照和暂存页只包含公开资料、已删除 ID 与授权记录，不传 API Key、密文、原库密钥文件、原生客户端目录或登录会话。姓名、标签、节点 ID 和授权记录仍属个人数据，请保护两个目录。
- 使用 `AGENTDROME_VAULT_KEY_FILE` 的部署不支持这种交接。请保留外置密钥和现有绑定，勿临时取消配置或将外置文件复制进目标目录。密钥缺失、原有密文无法读取或旧外部实现不支持 `account.snapshot` 和 `account.restore` 时，先恢复原库，按原实现的说明升级或导出。
- 进程插件与宿主使用同一个系统用户。只安装已核对发行来源和摘要的程序。权限检查限制宿主调用，未提供操作系统级文件隔离。
- 交接前停止其他写入者，备份请保留独立的文件副本。账号库、密钥、SQLite 附属文件和交接暂存文件均不应与其他目录共用硬链接。写入前的检查无法排除后续路径被其他程序替换。发现共享文件时请先核实来源，保留原件和备份，再在隔离目录复核。

## 预演与切换

在解包后的发行目录中操作。「插件」页提供当前主机适用的命令。使用自定义数据目录时每条命令都要指定相同的 `--home`。

```sh
./agentdrome plugin doctor
./agentdrome plugin install ./agentdrome-accounts-reauth --trust --allow provider.references
./agentdrome plugin replace accounts accounts-reauth --group accounts
```

安装只需一次。保留候选的停用状态，只授予用来阻止删除仍被引用账号的 `provider.references`。候选未获授权或多授了其他依赖时，先用 `./agentdrome plugin authorize accounts-reauth --allow provider.references` 预演，核对后追加 `--apply`，再重新预演替换。

核对两侧插件 ID、版本、外部可执行程序摘要、`source_summary` 和 `destination_summary`。`api_keys` 是 API 账号总数，`ready` 是该端已保存密钥的数量，`reauthorize` 包括原先就缺少密钥的账号。`grants` 包括存量授权关系，实际能否使用还取决于节点、到期时间、供应商和账号当前状态。

```sh
./agentdrome plugin replace accounts accounts-reauth --group accounts --expect '<plan_sha256>' --reauthorize --apply
```

把占位符换成本轮计划的 `plan_sha256`。提示 `overwrite_required` 时，先检查目标是否有独有资料。只有在已备份、允许删除目标既有资料和密钥记录时才追加 `--overwrite`。覆盖不会合并两个目录，也不保证从备份或介质上擦除旧内容。两端资料或授权变化会使旧计划失效。

## 恢复使用

1. 刷新控制台，在「账号与供应商」核对账号、分组、标签、节点和授权到期时间。需要撤权时先调整，再补录。
2. 在原账号行选择「补录密钥」。输入该账号的新密钥并确认。不要把密钥写入命令行、名称、标签或迁移说明。补录只改变当前账号的密钥，保留当时的授权范围。账号库或修订变化时关闭表单，刷新并重新核实。
3. 原生身份继续在对应机器独立登录并核实。重新检查关联供应商、调用方授权和本机代理的修订，必要时重新预演并确认。代理不会自动转到旧账号库。可用 `./agentdrome invoke account.list` 检查状态，在中心用 `./agentdrome invoke assignment.history` 核对授权记录。

## 中断与回退

确认期间宿主串行处理写入，源库保持绑定。目标先暂存，事务内再检查实际写入。宿主按页重新读取目标，核对内容、顺序和计数，要求已授权 API 账号数降至零，最后一次性变更整组绑定。中断后先看 `capabilities` 和 `plugin list`。若仍指向原库，检查并重新预演。目标可能已经写入，此时重复交接需要重新确认覆盖。若已指向新库，应在新库继续核实，避免把新写入丢掉。

```sh
./agentdrome plugin replace accounts-reauth accounts --group accounts
./agentdrome plugin replace accounts-reauth accounts --group accounts --expect '<新的 plan_sha256>' --reauthorize --overwrite --apply
```

仅在确认旧库可以覆盖后使用第二条。回退会带回切换后新增的资料，并移除目标原有的旧密钥记录。回退后再次补录。启用、停用、解绑或普通重新绑定均不能代替反向迁移。

旧版本只有一个可用的全局账号库时，升级沿用该实现。旧配置没有选出唯一实现，或同一个库遗留了局部绑定时，可在核对数据实际位置后用 `plugin bind account.list 原实现ID` 预演首次归属或范围修复。多个库冲突、已经交接过却缺失绑定时，请停服核对备份，不能直接认领。
