# Linux 节点的停机加密备份与恢复演练

`agentdrome recovery` 只在本机运行，不接受 `--node`。三条命令都不连接服务、不请求上游、不启动宿主或插件。备份适用于整个节点。只需迁移或合并账本时，请参阅[账本维护](ledger-retention.md)。

**恢复副本和原节点共用同一个节点身份和 TLS 私钥。不要同时启动两份。** 仅对可信来源的归档执行恢复。恢复后先核对配对、授权、插件来源和定时任务，再决定是否将副本投入使用。

## 准备

1. 确认实际的 `AGENTDROME_HOME` 和发行版本。停止该节点及所有直接写入数据目录的工具。已有节点必须能独占 `host.lock`，备份、校验和恢复期间都要保持停机。其他程序自行写文件时，单靠这把锁无法保证一致性。
2. 选择当前用户拥有、权限为 `0700` 的私有父目录。归档、备份密钥和新目录都要位于源目录之外，路径相互独立。恢复文件归执行命令的用户所有。跨机恢复时先核对目标服务用户、外置密钥和插件路径，归档不会绑定原机器的数字 UID。请选择本地文件系统，需支持 `openat2`、`renameat2(RENAME_NOREPLACE)` 和 `/proc/self/fd`。
3. 准备独立备份密钥。初次使用 `--create-key` 生成 32 个随机字节，已有专用密钥必须是私有二进制文件，建议权限 `0600`。命令行只传文件路径。将密钥与归档分开保管，丢失密钥将无法恢复。不得使用口令文本、账号库密钥或 TLS 私钥。

```sh
SOURCE="$HOME/.local/state/agentdrome"
ARCHIVE="$HOME/node-backups/before-upgrade.ad"
KEY="$HOME/node-keys/before-upgrade.key"
NEW_HOME="$HOME/node-drills/before-upgrade"
mkdir -m 0700 -p "$HOME/node-backups" "$HOME/node-keys" "$HOME/node-drills"
```

## 备份和校验

预演会读取完整目录并计算摘要，不生成归档或密钥。核对返回的路径、`result.snapshot` 中的文件数、字节数、插件文件数、WAL 数量和摘要。

```sh
./agentdrome --home "$SOURCE" --json recovery backup "$ARCHIVE" --key-file "$KEY" --create-key
```

将本次 `result.plan_sha256` 填入确认命令。若复用已保存的备份密钥，预演和确认都去掉 `--create-key`，改用新的归档文件名。

```sh
./agentdrome --home "$SOURCE" --json recovery backup "$ARCHIVE" --key-file "$KEY" --create-key \
  --apply --expect '<备份预演的 plan_sha256>'
./agentdrome --home "$SOURCE" --json recovery verify "$ARCHIVE" --key-file "$KEY"
```

执行时重新计算计划，逐块加密，回读认证后再发布。不会覆盖同名文件。如果新密钥已生成而归档未发布，请妥善保管该密钥，核实磁盘状态后可按复用密钥的流程重新预演。

`verify` 在内存中流式认证所有记录，检查路径、顺序、长度、归档终止记录、完整内容摘要和按摘要命名的插件程序。它不会解压文件，也不会验证每个插件数据库的业务状态。**完成恢复演练后再依赖这份归档进行升级。** 若原盘已丢失，校验和恢复时的 `--home` 可指向已经不存在的旧路径，命令不会初始化它。

## 恢复演练

`--to` 必须是全新路径，已存在的空目录也会被拒绝。校验和恢复时，`--home` 只指定本机停机锁目录，见 `result.lock_home` 和 `result.lock_home_present`。它不能证明归档来自哪个节点，也无法检查另一台机器的运行状态。先核对归档、目标、文件计数，并将 `result.snapshot.sha256` 与备份时另行保存的摘要比对。确认值每次从对应预演获取，不能复用备份的确认值。

```sh
./agentdrome --home "$SOURCE" --json recovery restore "$ARCHIVE" --key-file "$KEY" --to "$NEW_HOME"
./agentdrome --home "$SOURCE" --json recovery restore "$ARCHIVE" --key-file "$KEY" --to "$NEW_HOME" \
  --apply --expect '<恢复预演的 plan_sha256>'
```

执行时先完整认证归档，再解压至目标同级的私有临时目录，回读核对目录摘要。仅在这个副本中打开宿主 SQLite，检查数据库、证书与私钥、配对和已安装插件引用，清除记住的浏览器登录，合并宿主 WAL 并建立新的空运行锁。最后以原子且不覆盖的方式发布目录。原目录和服务配置保持原状，输出的 `started` 为 `false`。

- 只有实际恢复成功后才会输出 `result.restored_node`。请核对节点 ID、角色、证书指纹和配对数量（`id`、`role`、`fingerprint`、`paired_count`）。如与预期不符，保持停机，重新确认归档来源。
- `result.disabled_probe_plans` 为本次停用的自动模型请求计划数量。旧快照中已授权的计划会清除并递增对应版本，已停用的计划保持原状。原有执行记录、预算预留和已使用窗口按快照保留。重新授权前，先核对备份之后的实际调用和开销。
- `result.snapshot.sha256` 记录备份内容。版本切换使用的 `result.snapshot.cold_sha256` 另排除顶层 `rollouts.json`，方便核对停机时的数据。
- `result.restored_sha256` 记录清理后的冷状态，可能与备份时不同。恢复时生成私有 `.recovery-receipt`，用备份专用密钥认证前后两个冷摘要。版本回退前请保留该文件及独立密钥，不要启动副本、打开插件或改写业务状态。内容变化后需重新演练。
- 重新上线前要审核备份时间点之后发生的授权撤销、节点解绑和账号变化。这些变更不会自动应用到旧快照。除浏览器登录和自动模型请求计划外，按备份时间点恢复权限。需要保留更新记录时，另行备份当前目录。
- 出现异常时先检查目标是否已经发布，切勿覆盖或复用已有目录。正常校验失败时会清理本次创建的临时副本，包括只读目录。若断电、临时目录被替换或清理失败，请检查同级 `.agentdrome-recovery-*` 临时目录。其内容已解密，应按节点原件保护。

## 覆盖范围

| 项目 | 恢复行为 |
| --- | --- |
| 节点身份、TLS、配对、授权、插件绑定、审计、任务状态 | 按快照恢复，清除浏览器登录并停用自动模型请求计划，宿主数据库在副本中完成 WAL 检查点 |
| 安装到节点内的插件程序、私有目录、插件 SQLite 数据和 WAL | 保留内容和所有者执行权限，去除组及其他用户权限，不执行程序 |
| 数据目录内的账号库和内部 `vault.key` | 一并加密保存。持有归档和备份密钥的人能接触这些数据 |
| `AGENTDROME_VAULT_KEY_FILE` 指向的外置密钥 | 需要另外备份并在使用账号库前重新配置。不得放在源目录、恢复目录或与备份密钥共用路径 |
| `endpoint.json`、原运行锁、已知定价锁、SQLite 共享内存索引、旧恢复凭据 | 不复制，浏览器需要重新登录 |
| 节点目录外的原生应用、登录、项目、系统钥匙串、安装包和服务单元 | 另行备份，恢复不会替换或重写外部路径 |

归档不跟随符号链接、不跨越源目录内的挂载点。遇到硬链接、设备、套接字、管道、特殊权限位、非当前用户文件、不可读内容或并发修改会中止。文件名须为 UTF-8，拒绝控制字符、反斜杠及上级路径。单路径小于 4096 字节，层级最多 64，最多 20 万个目录项，路径累计不超过 32 MiB。文件内容按最多 1 MiB 分块。每份归档使用随机盐，通过 `ring` 的 HKDF-SHA256 派生独立 AES-256-GCM 密钥。文件名、内容和最终摘要都经过认证加密，归档大小和分块长度可见。
