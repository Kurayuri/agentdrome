import { Suites } from './Suites'
import { AccountTransfers, accountTransfer } from './AccountTransfers'
import { ManagedTransfers, pinnedSelection } from './ManagedTransfers'
import { lazy, Suspense, useState } from 'react'
import { Box, ChevronDown, Puzzle, Search } from 'lucide-react'
import {
  actionKey,
  bindingFor,
  bindingGroup,
  scope,
  visible,
  type Action,
  type Plugin,
} from './contracts'
import { useIdentity } from './identity/Identity'
import { useDashboard } from './dashboard'
import { management } from './pluginManagement'
import { Badge, Empty, Notice, Panel, Pending, Table, translate } from './ui'

const Console = lazy(() => import('./management/Management').then(({ Console }) => ({ default: Console })))

function bind(action: Action) {
  return management('bind', '绑定到 ' + action.plugin, { ...bindingFor(action) })
}

// Ledger operations must all see one database. Only the host's transactional
// replacement workflow can migrate them. Never offer per-action overrides.
const ledger = new Set(
  [
    'ingest',
    'summary',
    'history',
    'quota',
    'export',
    'restore',
    'import',
    'compare',
    'reprice',
    'exclusions',
    'reconcile',
    'quota_status',
    'sources',
    'backup',
    'backups',
    'recover',
    'maintain',
  ].map((id) => 'telemetry.' + id),
)

function choices(groups: Action[][], locked: Set<string>) {
  const seen = new Set<string>()
  return groups.filter(([action]) => {
    if (locked.has(action.capability.id)) return false
    const family = action.group
    if (!family) return true
    const { app, instance } = bindingFor(action)
    const key = JSON.stringify([family.members[0], app, instance])
    if (seen.has(key)) return false
    seen.add(key)
    return true
  })
}

function bindingLabel(action: Action) {
  const group = action.group
  const target = group?.scope === 'global' ? '全部应用和实例' : scope(action)
  return [action.capability.id, group && '整组', target].filter(Boolean).join(' · ')
}

function PluginRow({ entry, standby }: { entry: Plugin; standby?: boolean }) {
  const { snapshot, local, actions, launch } = useDashboard()
  const { admin } = useIdentity()
  const { manifest, enabled, error, status, builtin } = entry
  const isLocal = snapshot.node.id === local.id
  const canUninstall =
    !admin && isLocal && !builtin && !enabled && !snapshot.bindings.some((b) => b.plugin === manifest.id)
  const grants = isLocal ? entry.grants : undefined
  const missing = isLocal ? (entry.missing_grants ?? []) : []
  const offers = manifest.capabilities.filter((cap) => visible(cap, isLocal, snapshot.node.role))
  const candidate =
    !admin && isLocal &&
    status === 'disabled' &&
    manifest.apps.length === 1 &&
    manifest.capabilities.length === 1 &&
    offers[0]?.id === 'usage.collect'
  const verb = enabled ? '停用' : '启用'
  const dependencies = manifest.requires.filter((id) =>
    snapshot.plugins.some((p) =>
      p.manifest.capabilities.some((c) => c.id === id && visible(c, isLocal, snapshot.node.role)),
    ),
  )
  return (
    <article className="plugin">
      <header>
        <div className="app-icon">
          <Puzzle size={17} />
        </div>
        <div className="stack">
          <strong>{manifest.name}</strong>
          <small>
            {manifest.id} · v{manifest.version} · {builtin ? '内置' : '外部'}
          </small>
        </div>
        <div className="ml-auto flex items-center gap-3">
          <Badge status={status} />
          {candidate && (
            <button
              className="btn small"
              onClick={() =>
                launch(
                  bind({
                    plugin: manifest.id,
                    capability: offers[0],
                    app: manifest.apps[0],
                    instance: 'default',
                  }),
                )
              }
            >
              预演切换
            </button>
          )}
          {canUninstall && (
            <button
              className="btn small"
              onClick={() => launch(management('uninstall', '卸载 ' + manifest.name, { id: manifest.id }))}
            >
              卸载
            </button>
          )}
          {!admin && isLocal && !standby && (enabled || status !== 'failed') && (
            <button
              className="btn small"
              onClick={() =>
                launch(
                  management(enabled ? 'disable' : 'enable', verb + ' ' + manifest.name, {
                    id: manifest.id,
                  }),
                )
              }
            >
              {verb}
            </button>
          )}
        </div>
      </header>
      {manifest.description && <p className="muted">{manifest.description}</p>}
      {!admin && standby && <p className="muted">账号库迁移候选需保持停用，请按本机终端步骤切换。</p>}
      {error && <Notice>{error}</Notice>}
      {missing.length > 0 && (
        <p className="grant-note">
          {missing.length} 项依赖未授权，使用这些能力时可能受限。可选依赖按需授权。
        </p>
      )}
      <details>
        <summary>
          能力与权限 · {offers.length}
          <ChevronDown size={15} />
        </summary>
        <p className="muted">声明权限　{manifest.permissions.join('、') || '无声明'}</p>
        <p className="muted">可见依赖　{dependencies.join('、') || '无'}</p>
        {grants && <p className="muted">已授权调用　{grants.join('、') || '无'}</p>}
        {missing.length > 0 && <p className="muted">未授权依赖　{missing.join('、')}</p>}
        {!builtin && (grants?.length || missing.length) ? (
          <p className="muted">
            {admin ? '在管理中心 → 插件与套件 → 已登记插件中逐项核准或撤回依赖。' :
              <>本机可用 <code>agentdrome plugin authorize</code> 调整授权。新清单替换全部授权，请用 <code>--allow</code> 逐项指定。</>}
          </p>
        ) : null}
        {offers.map((cap) => {
          const available = actions.filter((a) => a.plugin === manifest.id && a.capability.id === cap.id)
          return (
            <div key={cap.id} className="offer">
              <span className="stack">
                <strong>{cap.title}</strong>
                <small>
                  {cap.id} · {translate(cap.effect)}
                </small>
              </span>
              <div className="flex flex-wrap gap-2">
                {available.map((action) => (
                  <button className="link" key={actionKey(action)} onClick={() => launch({ action })}>
                    {scope(action) || '调用'}
                  </button>
                ))}
              </div>
            </div>
          )
        })}
      </details>
    </article>
  )
}

export function Plugins() {
  const {
    snapshot,
    local,
    actions,
    conflicts: allConflicts,
    alternatives: allAlternatives,
    launch,
  } = useDashboard()
  const { admin } = useIdentity()
  const [managing, setManaging] = useState(false)
  const locked = new Set([...ledger, ...(snapshot.requires_transfer ?? [])])
  const accountGroup = bindingGroup(snapshot, 'account.list')
  if (accountGroup?.members.some((id) => locked.has(id)))
    accountGroup.members.forEach((id) => locked.add(id))
  const conflicts = choices(allConflicts, locked)
  const alternatives = choices(allAlternatives, locked)
  const stale = snapshot.bindings.some(
    (b) => bindingGroup(snapshot, b.capability)?.scope === 'global' && (b.app || b.instance),
  )
  const ledgerConflict = allConflicts.some((group) =>
    [
      'telemetry.ingest',
      'telemetry.summary',
      'telemetry.history',
      'telemetry.quota',
      'telemetry.restore',
      'telemetry.export',
    ].includes(group[0].capability.id),
  )
  const [filter, setFilter] = useState('')
  const list = snapshot.plugins.filter(({ manifest }) =>
    [manifest.name, manifest.id, manifest.description, ...manifest.capabilities.map((c) => c.id)]
      .join(' ')
      .toLowerCase()
      .includes(filter.toLowerCase()),
  )
  const isLocal = snapshot.node.id === local.id
  const editable = isLocal && !admin
  const accounts = editable && local.online ? accountTransfer(snapshot, actions) : undefined
  const bindings = snapshot.bindings.filter(
    (binding) =>
      (!ledger.has(binding.capability) || binding.capability === 'telemetry.summary') &&
      snapshot.plugins.some((p) =>
        p.manifest.capabilities.some(
          (cap) => cap.id === binding.capability && visible(cap, isLocal, snapshot.node.role),
        ),
      ),
  )
  return (
    <>
      {admin && (
        <Panel title="插件与套件" extra={
          <button className="btn primary" onClick={() => setManaging(true)}>管理插件与套件</button>
        }>
          <p className="panel-note">在管理中心核对目标节点，安装、更新或回退程序，设置授权与能力绑定。</p>
        </Panel>
      )}
      {admin && managing && <Suspense fallback={<Pending />}>
        <Console key={snapshot.node.id} initialPanel="plugins" close={() => setManaging(false)} />
      </Suspense>}
      {isLocal && <Suites />}
      {editable && <ManagedTransfers />}
      {accounts && <AccountTransfers key={accounts.from + accounts.step} plan={accounts} />}
      {ledgerConflict && (
        <Notice>用量账本暂不可用。请核对目标节点的插件状态与整组迁移条件。</Notice>
      )}
      {stale && <Notice>部分能力组需要全局绑定。旧的局部绑定已暂停，请在目标节点重新选择整组实现。</Notice>}
      {conflicts.length > 0 && (
        <Panel title="待绑定能力">
          {conflicts.map((options) => (
            <div className="offer" key={actionKey(options[0])}>
              <span className="stack">
                <strong>{options[0].capability.title}</strong>
                <small>{bindingLabel(options[0])}</small>
              </span>
              {editable
                ? options.map((action) => (
                    <button key={action.plugin} className="btn small" onClick={() => launch(bind(action))}>
                      选择 {action.plugin}
                    </button>
                  ))
                : admin ? '请在管理中心选择实现' : '请在目标节点绑定'}
            </div>
          ))}
        </Panel>
      )}
      <Panel
        title="已安装插件"
        className="plugin-list"
        extra={
          <label className="filter">
            <Search size={16} />
            <input
              type="search"
              placeholder="搜索插件或能力"
              aria-label="搜索插件"
              value={filter}
              onChange={(event) => setFilter(event.target.value)}
            />
          </label>
        }
      >
        {list.map((p) => (
          <PluginRow key={p.manifest.id} entry={p} standby={p.manifest.id === accounts?.to} />
        ))}
        {!list.length && <Empty title={filter ? '没有匹配的插件' : '暂未安装插件'} icon={Box} />}
        <p className="panel-note">
          {admin ? '在管理中心 → 插件与套件 → 安装与更新中上传程序或查看受信目录。' :
            <>在目标节点的终端运行 <code>agentdrome plugin catalog list INDEX</code> 可查看自建索引。</>}
          安装前请独立核对程序来源、版本、摘要和权限。索引安装后还需单独授权和启用。
          外部插件停用并解除绑定后可卸载，数据会保留。
          共享状态的能力会一起绑定或解绑，预览时可核对范围。用量账本和已迁移的能力组需整体迁移。
        </p>
      </Panel>
      {editable && alternatives.length > 0 && (
        <Panel title="切换实现">
          {alternatives.map((options) => (
            <div key={actionKey(options[0])} className="offer">
              <span className="stack">
                <strong>{options[0].capability.title}</strong>
                <small>{bindingLabel(options[0])}</small>
              </span>
              {options.map((action) => (
                <button key={action.plugin} className="btn small" onClick={() => launch(bind(action))}>
                  改用 {action.plugin}
                </button>
              ))}
            </div>
          ))}
        </Panel>
      )}
      <Panel title="显式绑定">
        {bindings.length ? (
          <Table columns={['能力', '应用', '实例', '实现插件', '状态', ...(editable ? ['操作'] : [])]}>
            {bindings.map((binding) => {
              const active = actions.some(
                (a) =>
                  a.capability.id === binding.capability &&
                  a.plugin === binding.plugin &&
                  (!binding.app || binding.app === a.app) &&
                  (!binding.instance || binding.instance === a.instance),
              )
              return (
                <tr key={JSON.stringify(binding)}>
                  <td>{ledger.has(binding.capability) ? '用量账本' : binding.capability}</td>
                  <td>{binding.app || '全部'}</td>
                  <td>{binding.instance || '全部'}</td>
                  <td>{binding.plugin}</td>
                  <td>
                    <Badge status={active ? 'active' : 'unavailable'} />
                  </td>
                  {editable && (
                    <td>
                      {locked.has(binding.capability) || pinnedSelection(snapshot, binding) ? (
                        '整组绑定'
                      ) : (
                        <button
                          className="link"
                          onClick={() => launch(management('unbind', '解除绑定', { ...binding }))}
                        >
                          解绑
                        </button>
                      )}
                    </td>
                  )}
                </tr>
              )
            })}
          </Table>
        ) : (
          <Empty title="尚无显式绑定">同一能力只有一个可用实现时，系统会自动选择。</Empty>
        )}
      </Panel>
    </>
  )
}
