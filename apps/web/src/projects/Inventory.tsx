import { useEffect, useRef, useState } from 'react'
import { Plus } from 'lucide-react'
import { appName, record, type Action, type Fields } from '../contracts'
import { Badge, DataState, Notice, Panel, Table } from '../ui'
import { digest, id, labels, objects, revision, string, useList, type Catalog } from './controller'

const stateLabels: Record<string, string> = {
  absent: '未同步',
  unsafe_file: '配置或目录权限不安全，请核对所有者、链接和写权限',
  home_changed: '默认客户端目录已更换',
  pending_sync: '上次写入结果不明，需核对文件',
  matched: '与文件一致',
  modified: '已被手动修改',
  missing: '受管内容缺失',
  unmanaged: '存在未受管同名项',
  unavailable: '配置目录不可用',
  invalid_config: '配置无法解析',
  disabled: '未启用',
  enabled: '已启用',
  outdated: '有新版本',
  conflict: '存在同名内容',
}

export function servers(data: Fields) {
  return objects(data.servers).map((row) => ({
    id: id(row.id),
    revision: revision(row.revision),
    digest: digest(row.digest),
    transport: string(row.transport),
    command: string(row.command),
    url: string(row.url),
    bearer_token_env_var: string(row.bearer_token_env_var),
    env_vars: Array.isArray(row.env_vars) ? row.env_vars.filter((v) => typeof v === 'string') : [],
    receipt: string(row.receipt),
    managed: row.managed === true,
    detachable: row.detachable === true,
    enabled: row.enabled === true,
    status: string(row.status),
    supported: row.supported === true,
    updated: row.managed_revision != null && row.managed_revision !== row.revision,
  }))
}

export function templates(data: Fields) {
  const pending = record(data.pending) ? data.pending : undefined
  const interrupted = data.status === 'recovery_required'
  if (interrupted && (!pending || (pending.app !== 'codex' && pending.app !== 'agy') || !string(pending.id)))
    throw new Error('无法核对中断发布的目标，请在本机查看目录。')
  return {
    recovery: interrupted ? { app: string(pending?.app), id: string(pending?.id) } : undefined,
    items: objects(data.items).map((row) => {
      if (row.kind !== 'prompt' && row.kind !== 'skill') throw new Error('不支持该资源类型。')
      const kind: 'prompt' | 'skill' = row.kind
      return {
        id: id(row.id),
        kind,
        revision: revision(row.revision),
        version: string(row.version),
        status: string(row.status),
        enabled: row.enabled === true,
        apps: Array.isArray(row.enabled_apps)
          ? row.enabled_apps.filter((v) => v === 'codex' || v === 'agy')
          : [],
        receipt: record(row.rollback) ? string(row.rollback.receipt) : '',
      }
    }),
  }
}

function Status({ value }: { value: string }) {
  return <span>{Object.hasOwn(stateLabels, value) ? stateLabels[value] : '待核对'}</span>
}

function Operation({
  action,
  children,
  onClick,
  primary = false,
}: {
  action?: Action
  children: string
  onClick: () => void
  primary?: boolean
}) {
  if (!action) return null
  return (
    <button className={primary ? 'btn small primary' : 'btn small'} onClick={onClick}>
      {primary && <Plus size={15} />}
      {children}
    </button>
  )
}

export function Servers({ catalog: c }: { catalog: Catalog }) {
  const query = useList(c, 'mcp.list', servers)
  const save = c.write('mcp.save'),
    sync = c.write('mcp.sync'),
    check = c.read('mcp.check')
  const remove = c.write('mcp.remove'),
    rollback = c.write('mcp.rollback')
  const app = appName(c.app)
  return (
    <Panel
      title="MCP 服务"
      label="MCP 服务"
      extra={
        <Operation
          primary
          action={save}
          onClick={() => c.open(save, { revision: 0, transport: 'http' }, '登记 MCP 服务', true)}
        >
          登记服务
        </Operation>
      }
    >
      <p className="panel-note">
        目录由两款应用共用。同步只改 {app}{' '}
        的默认配置。启用后，客户端可能执行程序、连接服务器或传递所选环境变量。检查不会实际连接。
      </p>
      <DataState query={query} empty={!query.data?.length ? '还未登记 MCP 服务' : undefined}>
        <Table columns={['服务与版本', '传输方式', '目标配置', '操作']}>
          {query.data?.map((row) => {
            const { id, revision, command, url, transport, env_vars, bearer_token_env_var, receipt } = row
            const pin = { id, revision }
            const apply = (action: string, title: string) =>
              c.open(sync, { ...pin, action }, title + ' · ' + id)
            // A newer catalog revision may require another client. The installed
            // revision remains under management until explicitly removed.
            const publish = row.supported && ['absent', 'matched'].includes(row.status)
            const installed = row.managed && row.status === 'matched'
            return (
              <tr key={id}>
                <td>
                  <span className="stack">
                    <strong>{id}</strong>
                    <small>修订 {revision}</small>
                  </span>
                </td>
                <td>
                  <span className="stack">
                    <span>{transport.toUpperCase()}</span>
                    <small>{transport === 'stdio' ? command : url}</small>
                  </span>
                </td>
                <td>
                  <span className="stack">
                    {!row.supported && <span>{installed ? '当前目录版本不兼容' : '此应用不支持'}</span>}
                    {(row.supported || row.managed) && <Status value={row.status} />}
                    {installed && <Badge status={row.enabled ? 'enabled' : 'disabled'} />}
                    {row.updated && <small>目录有新修订</small>}
                  </span>
                </td>
                <td>
                  <div className="project-actions">
                    <Operation action={check} onClick={() => c.open(check, pin)}>
                      检查
                    </Operation>
                    <Operation
                      action={save}
                      onClick={() =>
                        c.open(
                          save,
                          { ...pin, transport, command, url, bearer_token_env_var, env_vars },
                          '编辑 MCP 服务',
                          true,
                        )
                      }
                    >
                      编辑
                    </Operation>
                    {publish && (!row.enabled || row.updated) && (
                      <Operation action={sync} onClick={() => apply('enable', '同步并启用')}>
                        {row.enabled ? '同步新版本' : '同步并启用'}
                      </Operation>
                    )}
                    {installed && row.enabled && (
                      <Operation action={sync} onClick={() => apply('disable', '停用服务')}>
                        停用
                      </Operation>
                    )}
                    {installed && (
                      <Operation action={sync} onClick={() => apply('remove', '移除已同步的配置')}>
                        移除配置
                      </Operation>
                    )}
                    {receipt && (
                      <Operation action={rollback} onClick={() => c.open(rollback, { id, receipt })}>
                        回退
                      </Operation>
                    )}
                    {row.detachable && !installed && row.status !== 'absent' && (
                      <Operation action={sync} onClick={() => apply('detach', '保留原文件并解除托管')}>
                        解除托管
                      </Operation>
                    )}
                    {!row.managed && (
                      <Operation action={remove} onClick={() => c.open(remove, pin)}>
                        删除登记
                      </Operation>
                    )}
                  </div>
                </td>
              </tr>
            )
          })}
        </Table>
      </DataState>
    </Panel>
  )
}

export function Templates({ catalog: c }: { catalog: Catalog }) {
  const query = useList(c, 'resources.list', templates)
  const save = c.write('resources.save'),
    install = c.write('resources.install'),
    set = c.write('resources.set')
  const remove = c.write('resources.remove'),
    rollback = c.write('resources.rollback')
  const detach = c.write('resources.detach'),
    recover = c.write('resources.recover')
  const [message, setMessage] = useState('')
  const request = useRef<AbortController | undefined>(undefined)
  useEffect(() => () => request.current?.abort(), [])
  async function edit(row: ReturnType<typeof templates>['items'][number]) {
    request.current?.abort()
    const controller = new AbortController()
    request.current = controller
    setMessage('')
    try {
      const { id, kind, revision, version } = row
      const value = await c.inspect('resources.get', { id }, controller.signal)
      if (controller.signal.aborted) return
      if (
        value.id !== id ||
        value.kind !== kind ||
        value.revision !== revision ||
        value.version !== version ||
        typeof value.content !== 'string'
      )
        throw new Error('模板已变更，请重新核对版本。')
      c.open(save, { id, kind, revision, version, content: value.content }, '编辑模板并提高版本号', true)
    } catch (error) {
      if (!controller.signal.aborted) setMessage(error instanceof Error ? error.message : '无法打开模板。')
    }
  }
  const init = { revision: 0, kind: 'skill', version: '1.0.0' }
  const recovery = query.data?.recovery
  return (
    <Panel
      title="技能与提示词"
      label="技能与提示词"
      extra={
        !recovery && (
          <div className="project-actions">
            <Operation
              action={install}
              onClick={() => c.open(install, { ...init, source: 'local' }, undefined, true)}
            >
              从本机导入
            </Operation>
            <Operation action={save} primary onClick={() => c.open(save, init, '新建模板', true)}>
              新建模板
            </Operation>
          </div>
        )
      }
    >
      <p className="panel-note">
        只保存 Markdown 文本。修改共享模板后，在 {appName(c.app)}{' '}
        中单独启用或更新。手动修改过的文件需要先核对，解除托管会保留文件。
      </p>
      {message && <Notice>{message}</Notice>}
      {recovery ? (
        <div className="project-message">
          <Notice>
            {appName(recovery.app)} 的 {recovery.id} 发布未完成。
            {recovery.app === c.app ? '请先核对文件，再恢复操作。' : '请切换至该应用核对文件与恢复操作。'}
          </Notice>
          <Operation
            action={recovery.app === c.app ? recover : undefined}
            onClick={() => c.open(recover, {}, undefined, true)}
          >
            核对发布状态
          </Operation>
        </div>
      ) : (
        <DataState query={query} empty={!query.data?.items.length ? '还没有模板' : undefined}>
          <Table columns={['模板', '版本', '目标状态', '操作']}>
            {query.data?.items.map((row) => {
              const { id, revision, receipt } = row
              const pin = { id, revision }
              return (
                <tr key={id}>
                  <td>
                    <span className="stack">
                      <strong>{id}</strong>
                      <small>{labels[row.kind]}</small>
                    </span>
                  </td>
                  <td>
                    <span className="stack">
                      <span>{row.version}</span>
                      <small>修订 {revision}</small>
                    </span>
                  </td>
                  <td>
                    <span className="stack">
                      <Status value={row.status} />
                      {!!row.apps.length && <small>已分配给 {row.apps.map(appName).join('、')}</small>}
                    </span>
                  </td>
                  <td>
                    <div className="project-actions">
                      <Operation
                        action={c.read('resources.check')}
                        onClick={() => c.open(c.read('resources.check'), { id })}
                      >
                        检查来源
                      </Operation>
                      {c.read('resources.get') && (
                        <Operation action={save} onClick={() => void edit(row)}>
                          编辑
                        </Operation>
                      )}
                      {['disabled', 'outdated'].includes(row.status) && (
                        <Operation action={set} onClick={() => c.open(set, { ...pin, enabled: true })}>
                          {row.status === 'outdated' ? '更新' : '启用'}
                        </Operation>
                      )}
                      {row.enabled && ['enabled', 'outdated'].includes(row.status) && (
                        <Operation action={set} onClick={() => c.open(set, { ...pin, enabled: false })}>
                          停用
                        </Operation>
                      )}
                      {receipt && row.status !== 'unavailable' && (
                        <Operation action={rollback} onClick={() => c.open(rollback, { id, receipt })}>
                          回退
                        </Operation>
                      )}
                      {(row.enabled || receipt) &&
                        ['missing', 'modified', 'unavailable'].includes(row.status) && (
                          <Operation action={detach} onClick={() => c.open(detach, pin)}>
                            {row.enabled ? '保留文件并解除托管' : '解除旧目录回退记录'}
                          </Operation>
                        )}
                      {!row.enabled && !row.apps.length && (
                        <Operation action={remove} onClick={() => c.open(remove, pin)}>
                          卸载
                        </Operation>
                      )}
                    </div>
                  </td>
                </tr>
              )
            })}
          </Table>
        </DataState>
      )}
    </Panel>
  )
}
