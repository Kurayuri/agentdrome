# Linux 控制台管理员与通行密钥

## 首次部署

在每台要管理的设备完成一次登记。默认浏览器地址为 `http://localhost:7840/`，使用其他端口时相应更换。监听仍限制在 IPv4 回环。旧的 `127.0.0.1` 登录页提供不携带凭据的跳转。首次安装者从该节点的私有 Agentdrome 数据目录读取 `bootstrap.txt`，在页面粘贴一次性引导码，填写管理员名称、通行密钥名称，并按系统提示完成 WebAuthn 验证。不要将引导码放入网址、网页目录、日志或消息中。引导码只在初次登记前有效，15 分钟过期。尚未登记且已过期时，由安装者重启该节点服务生成新码。

在部署远程中心之前，设定 `AGENTDROME_CONSOLE_ORIGIN=https://console.example.org`（替换为真实外部来源，含非默认端口，不含路径）。HTTPS 反向代理应保留原始 Host，只发布 Web 与控制台 API，限制入口访问并避免记录请求正文、Cookie 和 Authorization。不要暴露 `/internal`。后端不采信浏览器提交的域名或转发头来设置通行密钥范围。首次登记选定的 DNS 名称必须继续可用，已有 localhost 密钥不能直接移到另一域名。参见 [WebAuthn 的 RP ID 与来源规则](https://www.w3.org/TR/webauthn-3/#relying-party-identifier)与 [webauthn-rs 的凭据登记接口](https://docs.rs/webauthn-rs/0.6.3/webauthn_rs/struct.Webauthn.html#method.start_passkey_registration)。

## 登录、撤销与恢复

- 登记后可直接用通行密钥登录。每台节点维护一名管理员。额外密钥属于同一管理员，最多登记 16 枚。请提前在“登录与权限”中再次验证并登记备用密钥。
- 登录有效期最多 8 小时，敏感操作的再次验证有效期为 5 分钟。分别在每台目标的实际来源进行首次信任引导。登录凭据需要当前来源的标签页证明及 HttpOnly Cookie，重启后重新登录。
- 可以撤销其他密钥和记住的浏览器。撤销一枚同步的通行密钥会对使用同一凭据的副本一起生效。切换到备用密钥登录后才能撤销当前密钥。普通的临时链接、旧版设备和配对关系均不授予管理权限。
- 节点冷备份不包含本次引导文件。恢复到新目录时会清除旧设备授权、通行密钥登记与旧引导状态，需再次引导。没有登录凭据时不能用旧链接重设管理员。保留原始数据和外置密钥，按节点恢复流程操作。

## W02 验收记录

Linux x86_64，隔离 HOME，Chromium 虚拟认证器。测试命令在仓库根目录执行。HTTPS 用例只在测试上下文接受一次性的自签证书。

```sh
cargo test --locked --offline -p agentdrome identity::
python3 -B scripts/distribution.py build --offline
npm --prefix apps/web run build
node apps/web/test/v03/identity.mjs
python3 -B tests/framework/node_recovery.py --bin "$PWD/target/debug/agentdrome" -v
```

[后端测试](../../apps/agentdrome/src/identity/tests.rs)与[浏览器验收](../../apps/web/test/v03/identity.mjs)覆盖首次登记、错误引导、重新登录、受限再认证、添加和撤销、重启后重新登录、三端口相互独立、临时链接与记住浏览器不升级、审计字段和 [HTTPS 测试](../../apps/web/test/v03/identity-https.mjs)。[恢复回归](../../tests/framework/node_recovery.py)使用合成数据检查旧授权不被恢复。虚拟认证器不能证明某个物理安全密钥或生产反向代理的兼容性。
