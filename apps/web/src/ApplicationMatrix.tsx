import { appName, findAction, type Action } from './contracts'
import { applicationIds, collectors } from './applications'
import { nativeApps } from './native/catalog'
import { useDashboard } from './dashboard'
import { Panel, Table } from './ui'

/** Do not infer native support from a shared catalog or a sync/health route.
 * An outbox can remain available after its collector has been removed. */
function applicationSupport(actions: Action[], app: string) {
  function exact(id: string, effect: Action['capability']['effect']) {
    return actions.find((a) => a.app === app && a.instance === 'default' &&
      a.capability.id === id && a.capability.effect === effect)
  }
  const save = findAction(actions, 'provider.save', app)
  const catalog = save?.capability.effect === 'write' &&
    nativeApps(save.capability.input_schema).some((entry) => entry.app === app)
  return {
    ...collectors(actions, app),
    start: exact('runtime.start', 'write'),
    managed: exact('instance.list', 'read') && exact('instance.save', 'write'),
    targets: exact('quota.targets', 'read') && exact('quota.query', 'refresh'),
    catalog,
    activate: exact('provider.activate', 'write'),
  }
}

function Available({ label, detail }: { label: string; detail?: string }) {
  return label ? (
    <span className="stack">
      <strong>{label}</strong>
      {detail && <small>{detail}</small>}
    </span>
  ) : <span className="muted">不可用</span>
}

export default function ApplicationMatrix() {
  const { actions, conflicts, snapshot, local } = useDashboard()
  const here = local.id === snapshot.node.id
  const extra = snapshot.plugins.find((p) => p.manifest.id === 'extra-usage')
  let status = here ? '未安装' : '当前不可见'
  if (extra) {
    status = !extra.enabled ? '已停用' : extra.status === 'ready' ? '已启用' : '尚未就绪'
  }
  return (
    <Panel title="应用能力" label="应用能力" extra={<a className="link" href="#usage">查看用量</a>}>
      <p className="panel-note">
        按当前节点默认实例已启用、已解析且当前可见的操作列出。可用表示有对应插件，仍需核实客户端、登录和授权。
        {!here && ' 远程视图不显示仅能在该节点本机执行的操作。'}
      </p>
      <Table columns={['应用', '采集会话用量', '启动实例', '查询额度', '配置供应商']}>
        {applicationIds(actions).map((app) => {
          const { usage, start, managed, nativeQuota, targets, catalog, activate } = applicationSupport(actions, app)
          const unbound = conflicts.some((group) => group.some((a) =>
            a.app === app && a.instance === 'default' && a.capability.id === 'usage.collect'))
          return (
            <tr key={app}>
              <td><span className="stack"><strong>{appName(app)}</strong><small>{app}</small></span></td>
              <td><Available label={usage ? '可采集' : unbound ? '需核对绑定' : ''} detail={usage?.plugin} /></td>
              <td><Available label={start ? '可启动' : managed ? '受管 CLI · 本机终端' : ''} /></td>
              <td><Available label={[nativeQuota && '原生登录', targets && '指定目标'].filter(Boolean).join('、')} /></td>
              <td><Available label={[catalog && '保存', activate && '启用已有配置'].filter(Boolean).join('、')} /></td>
            </tr>
          )
        })}
      </Table>
      <div className="panel-note wrap">
        <strong>可选采集器 extra-usage</strong>
        {' · '}{status}。仅采集五种客户端默认目录的会话用量。停用后不再发起新扫描，已有历史和待传记录保留。
        <details>
          <summary>安装与权限说明</summary>
          <p>
            在目标节点本机核对随发行包提供的程序，手动安装后到<a className="link" href="#plugins">插件管理</a>启用。
            启用后，定时采集和获授权的配对中心都能发起扫描。插件在本机解析可能含有正文的会话文件。
            计量记录包含事件标识、模型、时间和用量，不含会话正文。
          </p>
          <p>在已核实的发行包二进制目录执行 <code>agentdrome plugin install ./agentdrome-extra-usage --trust</code>。</p>
        </details>
      </div>
    </Panel>
  )
}
