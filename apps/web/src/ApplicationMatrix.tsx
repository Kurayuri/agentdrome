import { useState } from 'react'
import { appName, findAction, type Action, type Plugin } from './contracts'
import { applicationIds, bundledCollector, collectors, optionalCollectors, usageConflict } from './applications'
import { nativeApps } from './native/catalog'
import { useDashboard } from './dashboard'
import { Panel, Table } from './ui'
import './collector-guide.css'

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

function pluginState(plugin: Plugin | undefined, here: boolean) {
  if (!plugin) return here ? '未安装' : '当前不可见'
  if (plugin.status === 'failed') return '载入失败'
  if (!plugin.enabled) return '已停用'
  return plugin.status === 'ready' ? '已启用' : '尚未就绪'
}

function Command({ label, args }: { label: string; args: string }) {
  return <><dt>{label}</dt><dd><code>./agentdrome plugin {args}</code></dd></>
}

// The selector is informational. The target independently reviews the
// uploaded executable and resolves the active collector.
function CollectorGuide() {
  const { actions, conflicts, snapshot, local, openManagement } = useDashboard()
  const here = local.id === snapshot.node.id
  const installed = (id: string) => snapshot.plugins.find((p) => p.manifest.id === id)
  const [id, setId] = useState(() =>
    optionalCollectors.find((item) => installed(item.id))?.id ??
    (installed(bundledCollector) ? bundledCollector : optionalCollectors[0].id))
  const plugin = installed(id)
  const single = optionalCollectors.find((candidate) => candidate.id === id)
  const current = single && collectors(actions, single.app).usage
  const conflict = single && usageConflict(conflicts, single.app)
  const bundleState = pluginState(installed(bundledCollector), here)
  return (
    <div className="panel-note collector-guide">
      <strong>可选会话采集器</strong>　建议按应用单独安装。组合版 <code>{bundledCollector}</code> · {bundleState}，
      一次启用五种应用。两种版本均不预装，安装后需手动启用。
      <details>
        <summary>安装与权限说明</summary>
        <label>
          查看采集器说明
          <select aria-label="查看采集器说明" value={id} onChange={(event) => setId(event.target.value)}>
            <optgroup label="单应用版">
              {optionalCollectors.map(({ id, name }) => (
                <option key={id} value={id}>{name} · {pluginState(installed(id), here)}</option>
              ))}
            </optgroup>
            <option value={bundledCollector}>组合版 · 全部五种应用 · {bundleState}</option>
          </select>
        </label>
        <p aria-live="polite">
          <strong>{id} · {pluginState(plugin, here)}</strong>。
          {single ? '只读取 ' + single.name + ' 的默认会话目录。'
            : '可读取 ' + optionalCollectors.map((item) => item.name).join('、') + ' 的默认会话目录。'}
          {current && '该应用当前使用 ' + current.plugin + '。'}
          {conflict && '当前需核对绑定。'}
        </p>
        {openManagement ? (
          <p>核对程序来源和摘要后，在目标设备单独授权并启用。
            <button className="link ml-2" onClick={() => openManagement('plugins')}>管理采集器插件</button>
          </p>
        ) : <>
          <p>在目标 Linux 节点核对发行包和程序来源，再从发行包的二进制目录执行相应命令。请使用该节点的数据目录。</p>
          <dl>
            {((!plugin && !here) || plugin?.status === 'failed') && <Command label="本机核实" args="list" />}
            {!plugin && here && <Command label="首次安装" args={`install ./agentdrome-${id} --trust`} />}
            {(plugin || here) && !plugin?.enabled && plugin?.status !== 'failed' &&
              <Command label="启用" args={`enable ${id} --apply`} />}
            {plugin?.enabled && <Command label="停用" args={`disable ${id} --apply`} />}
          </dl>
        </>}
        <p>
          {!openManagement && <>在目标节点的{here ? <a className="link" href="#plugins">插件管理</a> : '插件管理'}中也可启用或停用。</>}
          同一应用只用一个采集器。两种版本同时启用且未绑定时，在“待绑定能力”中按应用选择并核对预演。
          停用组合版会影响使用它的所有应用。已绑定的应用不会自动改用其他实现。历史和待传记录保留。
        </p>
        <p>
          启用后，定时采集和获授权的配对中心都能发起扫描。会话原文仅在本机解析。
          上报的计量记录包含事件标识、模型、时间和用量。
        </p>
      </details>
    </div>
  )
}

export default function ApplicationMatrix() {
  const { actions, conflicts, snapshot, local, openManagement } = useDashboard()
  const here = local.id === snapshot.node.id
  return (
    <Panel title="应用能力" label="应用能力" extra={<a className="link" href="#usage">查看用量</a>}>
      <p className="panel-note">
        按当前节点默认实例已启用、已解析且当前可见的操作列出。可用表示有对应插件，仍需核实客户端、登录和授权。
        {!here && ' 远程视图不显示仅能在该节点本机执行的操作。'}
      </p>
      <Table columns={['应用', '采集会话用量', '启动实例', '查询额度', '配置供应商']}>
        {applicationIds(actions).map((app) => {
          const { usage, start, managed, nativeQuota, targets, catalog, activate } = applicationSupport(actions, app)
          const unbound = usageConflict(conflicts, app)
          return (
            <tr key={app}>
              <td><span className="stack"><strong>{appName(app)}</strong><small>{app}</small></span></td>
              <td><Available label={usage ? '可采集' : unbound ? '需核对绑定' : ''} detail={usage?.plugin} /></td>
              <td>{openManagement && app === 'codex'
                ? <button className="link" onClick={() => openManagement('instances')}>查看受管实例</button>
                : <Available label={start ? '可启动' : managed ? (openManagement ? '支持启动定义' : '受管 CLI · 本机终端') : ''} />}</td>
              <td><Available label={[nativeQuota && '原生登录', targets && '指定目标'].filter(Boolean).join('、')} /></td>
              <td><Available label={[catalog && '保存', activate && '启用已有配置'].filter(Boolean).join('、')} /></td>
            </tr>
          )
        })}
      </Table>
      <CollectorGuide key={snapshot.node.id} />
    </Panel>
  )
}
