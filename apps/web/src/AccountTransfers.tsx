import { useState } from 'react'
import { Check, Copy } from 'lucide-react'
import { bindingGroup, findAction, type Action, type Plugin, type Snapshot } from './contracts'
import { Panel } from './ui'

const builtin = 'accounts'
const alternate = 'accounts-reauth'
const dependency = 'provider.references'
const transfer = ['account.snapshot', 'account.restore']

// Only construct commands for the two distribution binaries. A third-party
// manifest, account label or path must never contribute shell text.
function implementsTransfer(plugin: Plugin, members: string[]) {
  const m = plugin.manifest
  return (
    !plugin.error &&
    m.protocol === 1 &&
    !m.apps.length &&
    !m.instances.length &&
    m.requires.length === 2 &&
    m.requires.includes(dependency) &&
    m.requires.includes('provider.list') &&
    m.permissions.length === 1 &&
    m.permissions.includes('vault') &&
    !plugin.grants?.some((id) => id !== dependency) &&
    m.capabilities.length === members.length + transfer.length &&
    members.every((id) => m.capabilities.some((c) => c.id === id && c.version === 1)) &&
    transfer.every((id) =>
      m.capabilities.some(
        (c) =>
          c.id === id &&
          c.version === 1 &&
          c.visibility === 'private' &&
          c.effect === (id === 'account.snapshot' ? 'read' : 'write'),
      ),
    )
  )
}

const authorized = (p: Plugin) =>
  p.grants?.includes(dependency) && !p.missing_grants?.includes(dependency)

export function accountTransfer(snapshot: Snapshot, actions: Action[]) {
  const from = findAction(actions, 'account.list')?.plugin
  const group = bindingGroup(snapshot, 'account.list')
  if (
    !snapshot.node.online ||
    group?.scope !== 'global' ||
    !group.members.includes('account.save') ||
    !group.members.some((id) => snapshot.requires_transfer?.includes(id)) ||
    (from !== builtin && from !== alternate) ||
    findAction(actions, 'account.save')?.plugin !== from
  )
    return
  const original = snapshot.plugins.find((p) => p.builtin && p.manifest.id === builtin)
  if (!original || !implementsTransfer(original, group.members)) return

  // Earlier releases could bind only one member of the global family.
  if (
    snapshot.bindings.some(
      (b) => group.members.includes(b.capability) && (b.app || b.instance || b.plugin !== from),
    )
  )
    return
  const to = from === builtin ? alternate : builtin
  const other = snapshot.plugins.find((p) => p.manifest.id === alternate)
  const source = from === builtin ? original : other
  if (!source || !authorized(source)) return
  if (!other) return { from, to, step: 'install' as const }
  if (
    other.builtin ||
    !implementsTransfer(other, group.members) ||
    !original.manifest.capabilities.every((c) =>
      other.manifest.capabilities.some(
        (entry) =>
          c.id === entry.id &&
          c.version === entry.version &&
          c.effect === entry.effect &&
          c.visibility === entry.visibility,
      ),
    )
  )
    return
  const target = to === builtin ? original : other
  if (target.enabled || target.status !== 'disabled') return
  if (authorized(target)) return { from, to, step: 'preview' as const }
  if (to === alternate && !target.grants?.length) return { from, to, step: 'authorize' as const }
}

function Command({ label, value }: { label: string; value: string }) {
  const [message, setMessage] = useState('')
  async function copy() {
    try {
      await navigator.clipboard.writeText(value)
      setMessage('已复制')
    } catch {
      setMessage('请手动复制')
    }
  }
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <code className="mono min-w-0 flex-1 basis-64 select-all [overflow-wrap:anywhere]">{value}</code>
      <button type="button" className="btn small" onClick={copy} aria-label={'复制' + label}>
        {message === '已复制' ? <Check size={14} /> : <Copy size={14} />}
        <span aria-live="polite">{message || '复制' + label}</span>
      </button>
    </div>
  )
}

export function AccountTransfers({ plan }: { plan: NonNullable<ReturnType<typeof accountTransfer>> }) {
  const { from, to, step } = plan
  const preview = `./agentdrome plugin replace ${from} ${to} --group accounts`
  return (
    <Panel title="账号库迁移" label="账号库迁移">
      <div className="plugin">
        <details open={step !== 'install'}>
          <summary>本机终端步骤 · {from} → {to}</summary>
          <p>
            先备份完整状态目录。在已核验的发行目录中使用本机服务相同的数据目录。
            使用外置密钥文件时无法迁移，请保留现有配置。
          </p>
          <p>
            只交接账号公开信息、节点授权及期限、授权审计和已删除账号 ID。
            密钥、密文与登录状态不随迁移复制。切换后原插件停用，原目录仍需保管。
          </p>
          {step === 'install' ? (
            <>
              <p>仅安装已审查的随包候选。安装后保持停用，刷新此页查看预演命令。</p>
              <Command
                label="安装命令"
                value="./agentdrome plugin install ./agentdrome-accounts-reauth --trust --allow provider.references"
              />
            </>
          ) : step === 'authorize' ? (
            <>
              <p>
                候选缺少检查供应商引用的权限。核对授权清单后追加 <code>--apply</code>，保持停用并刷新此页。
              </p>
              <Command
                label="授权预演"
                value="./agentdrome plugin authorize accounts-reauth --allow provider.references"
              />
            </>
          ) : (
            <>
              <p>预演后核对两端插件、账号数量、授权和覆盖范围。</p>
              <Command label="迁移预演" value={preview} />
              <p>
                用本轮预演的 <code>plan_sha256</code> 替换下方占位符。
                覆盖目标会清除其旧密钥记录。目标已有数据时，确认已备份并允许覆盖才追加
                <code>--overwrite</code>。
              </p>
              <Command
                label="确认模板"
                value={`${preview} --expect '<plan_sha256>' --reauthorize --apply`}
              />
            </>
          )}
          <p>
            迁移后刷新<a href="#accounts">账号与供应商</a>，逐个补录 API Key。原生账号按登录指引独立核实。
            回退时从当前实现反向迁移，重新预演并再次授权，不能直接启用旧副本。
          </p>
        </details>
      </div>
    </Panel>
  )
}
