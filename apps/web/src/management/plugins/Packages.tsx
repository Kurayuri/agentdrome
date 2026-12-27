import { useState } from 'react'
import { ApiError } from '../../api'
import { Notice, Panel, Pending, number, time } from '../../ui'
import { managementError } from '../review'
import { useAccess } from '../useAccess'
import { Upload } from './Delivery'
import { usePluginData, type Inventory } from './model'
import { inventory, validPlan, type PackageSource } from './packages-model'
import { InstalledDetails, PackageReview } from './packages-review'

function reportError(error: unknown) {
  if (error instanceof ApiError) {
    switch (error.code) {
      case 'conflict': return '资源摘要或已安装版本已变化，请重新核对来源与清单。'
      case 'invalid_request': return '无法核对目录包。请检查最低宿主版本、组件名称、入口、资源路径和文件类型。'
      case 'size_limit': return '包内文件大小、数量或清单超过上限。'
      case 'storage_error': return '目标无法读取目录包。请在目标设备核对目录及文件权限。'
      case 'forbidden': return '当前目标未委托此操作，或暂存内容不属于本次登录。'
    }
  }
  return managementError(error)
}

function Inspection({ source, expected, clear }: {
  source: PackageSource; expected?: string; clear: () => void
}) {
  const { node, allowed, preview } = useAccess('')
  const { data, error, isFetching } = usePluginData<unknown>('plugins.package_info', source)
  if (!allowed('plugins.package_info')) return <Notice>当前目标未委托查看目录包。</Notice>
  if (error) return <Notice>{reportError(error)}</Notice>
  if (isFetching) return <Pending />
  if (!validPlan(data, node.id) || expected && expected !== data.sha256)
    return <Notice>目标返回的目录包报告不完整或整包摘要不匹配，已阻止安装。</Notice>
  const action = 'plugins.package_' + data.action
  return <>
    <PackageReview report={data} />
    {allowed(action) ? <button className="btn primary"
      onClick={() => void preview(action, { ...source, digest: data.sha256 }, clear)}>
      {data.action === 'install' ? '预演整包安装' : '预演整包更新'}
    </button> : <Notice>目标只允许查看此目录包，尚未委托{data.action === 'install' ? '安装' : '更新'}。</Notice>}
  </>
}

interface Props { listing?: Inventory; registry: () => void }

function Catalog({ listing, registry }: Props) {
  const { allowed, preview, refresh } = useAccess('')
  const { data, error, isFetching } = usePluginData<unknown>('plugins.packages')
  const [selected, select] = useState<PackageSource>()
  const [expected, remember] = useState<Record<string, string>>({})
  const clear = () => select(undefined)
  const uploads = listing?.pending.filter(row => row.source.kind === 'package') || []
  const busy = (id: string) => !listing || listing.plugins.some(plugin => plugin.package === id &&
    (plugin.enabled || listing.bindings.some(binding => binding.plugin === plugin.id)))
  function inspect(source: PackageSource) {
    if (!allowed('plugins.package_info')) return null
    const matching = selected?.kind === source.kind && selected.id === source.id &&
      (source.kind === 'staged' || selected.kind === 'upload' && selected.sha256 === source.sha256)
    return <>
      <button className="btn small" aria-expanded={matching}
        onClick={() => matching ? clear() : select(source)}>{matching ? '收起目录包报告' : '核对目录包'}</button>
      {matching && <Inspection source={source} expected={source.kind === 'upload' ? expected[source.id] : undefined}
        clear={clear} />}
    </>
  }
  if (error) return <Notice>{reportError(error)}</Notice>
  if (data !== undefined && !inventory(data)) return <Notice>目录包清单不完整，请核对目标版本。</Notice>
  return <section className="pm pkg-catalog" aria-label="目录包管理">
    <div className="pm-row">
      <span>安装与更新按整包确认。启停、授权和绑定按组件管理。</span>
      <button className="btn small" disabled={isFetching}
        onClick={() => { clear(); refresh() }}>回读目录包</button>
    </div>
    <div className="pm-grid">
      {allowed('plugins.package_upload') && <Upload onPackage={(id, hash) => {
        remember(old => ({ ...old, [id]: hash }))
        clear()
      }} />}
      <Panel title="目标预置目录" label="目标预置目录">
        <div className="pm-section">
          <small>选择目标设备已暂存的目录标识。读取清单不会执行组件。</small>
          {!data ? <Pending /> : !data.staged.length ? <small>暂无预置目录。</small> :
            data.staged.map(({ id }) => <article key={id} className="pm-item" aria-label={'预置目录 ' + id}>
              <strong>{id}</strong>{inspect({ kind: 'staged', id })}
            </article>)}
        </div>
      </Panel>
    </div>
    {uploads.length > 0 && <Panel title="目录包暂存区" label="目录包暂存区">
      <div className="pm-section">
        {uploads.map(item => <article className="pm-item" key={item.id} aria-label={'暂存目录包 ' + item.sha256}>
          <div className="pm-row">
            <strong>{item.complete ? '上传已完成' : '上传未完成'}</strong>
            <small>{number(item.offset)} / {number(item.size)} 字节 · {time(item.expires_at)} 到期</small>
          </div>
          <code>传输 SHA-256 {item.sha256}</code>
          {item.complete && inspect({ kind: 'upload', id: item.id, sha256: item.sha256 })}
          {allowed('plugins.discard') && <button className="btn small"
            onClick={() => void preview('plugins.discard', { id: item.id }, clear)}>删除暂存</button>}
        </article>)}
      </div>
    </Panel>}
    <Panel title="已安装目录包" label="已安装目录包">
      <div className="pm-section">
        {!data ? <Pending /> : !data.packages.length ? <small>当前目标未安装目录包。</small> :
          data.packages.map(({ id, active, previous }) => <article className="pm-item" key={id} aria-label={'目录包 ' + id}>
            <div className="pm-row">
              <strong>{id} · {active.manifest.version}</strong>
              <small>最低宿主 {active.manifest.minimum_host}</small>
            </div>
            <code>整包 SHA-256 {active.sha256}</code>
            <InstalledDetails release={active} />
            {previous && <small>可回退至 {previous.manifest.version} · SHA-256 {previous.sha256}</small>}
            {allowed('plugins.package_uninstall') && busy(id) && <small>卸载前请先停用包内组件并解除相关绑定。</small>}
            <div className="pm-row">
              <button className="btn small" onClick={registry}>管理已登记组件</button>
              {previous && allowed('plugins.package_rollback') && <button className="btn small"
                onClick={() => void preview('plugins.package_rollback', { id }, clear)}>预演整包回退</button>}
              {allowed('plugins.package_uninstall') && <button className="btn small" disabled={busy(id)}
                onClick={() => void preview('plugins.package_uninstall', { id }, clear)}>预演整包卸载</button>}
            </div>
          </article>)}
      </div>
    </Panel>
  </section>
}

export function Packages(props: Props) {
  const { node, actions, allowed } = useAccess('')
  if (!actions.some(item => item.id === 'plugins.packages'))
    return <Notice>目标未提供目录包管理。请升级到支持目录包的版本，或在安装与更新中选择单文件程序。</Notice>
  if (!allowed('plugins.packages')) return <Notice>当前目标未委托查看目录包。</Notice>
  return <Catalog key={node.id} {...props} />
}
