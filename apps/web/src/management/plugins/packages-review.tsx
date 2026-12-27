import { number } from '../../ui'
import { names } from './model'
import type { Difference, Member, PackagePlan, Release } from './packages-model'
import './packages.css'

const changes = { add: '新增', replace: '更新', remove: '移除', keep: '保留' }
const actions = { install: '整包安装', upgrade: '整包更新', rollback: '整包回退', uninstall: '整包卸载' }
const visibility: Record<string, string> = { public: '公开', private: '私有', local: '仅本机' }
const effects: Record<string, string> = { read: '读取', write: '写入', refresh: '刷新' }

function Manifest({ member }: { member: Member }) {
  const { manifest, runtime, entry } = member
  return <>
    <span>{manifest.name} · {manifest.version} · {runtime === 'cordis' ? 'Cordis' : '进程 v1'}</span>
    <small>入口 {entry} · 应用 {names(manifest.apps, '不限')} · 实例 {names(manifest.instances, '不限')}</small>
    <small>声明权限 {names(manifest.permissions)} · 依赖 {names(manifest.requires)}</small>
    {manifest.capabilities.map(cap => <div className="pkg-cap" key={cap.id}>
      <span>{cap.id} · v{cap.version}</span>
      <small>{effects[cap.effect] || cap.effect} · {visibility[cap.visibility] || cap.visibility}
        {!!cap.inject?.length && ' · 必需依赖 ' + names(cap.inject)}</small>
    </div>)}
  </>
}

function Diff({ title, values }: { title: string; values: Difference }) {
  return <>
    {values.added.length > 0 && <strong className="pkg-risk">新增{title} {names(values.added)}</strong>}
    {values.removed.length > 0 && <span>移除{title} {names(values.removed)}</span>}
  </>
}

function Resources({ release, title }: { release: Release; title: string }) {
  const { resources, navigation } = release.manifest
  return <details open>
    <summary>{title} · {resources.length} 个资源 · {navigation.length} 个导航入口</summary>
    {navigation.map((nav, i) => <div className="pkg-group" key={i}>
      <span>{nav.title} · {nav.plugin} / {nav.capability}</span>
      <small>页面 {nav.page || '宿主视图'} · 可查询 {names(nav.queries)}</small>
    </div>)}
    {resources.map(file => <div className="pkg-group" key={file.path}>
      <span>{file.path}</span><code>SHA-256 {file.sha256}</code>
    </div>)}
  </details>
}

export function InstalledDetails({ release }: { release: Release }) {
  return <details>
    <summary>查看 {release.manifest.components.length} 个组件与资源</summary>
    {release.manifest.components.map(member => <div className="pkg-group" key={member.manifest.id}>
      <strong>{member.manifest.id}</strong>
      <Manifest member={member} />
    </div>)}
    <Resources release={release} title="当前版本" />
  </details>
}

export function PackageReview({ report }: { report: PackagePlan }) {
  const { current, next, components } = report
  const capabilities = next?.manifest.components.reduce((n, c) => n + c.manifest.capabilities.length, 0)
  return <section className="pkg-report" aria-label="目录包变更">
    <strong>{actions[report.action]} · {report.id} · {current?.manifest.version || '未安装'} → {next?.manifest.version || '移除'}</strong>
    {current && <>
      <code>当前 SHA-256 {current.sha256}</code>
      {!report.current_verified && <strong className="pkg-risk">当前版本文件未通过核验，无法保留为回退版本。</strong>}
    </>}
    {next && <>
      <code>整包 SHA-256 {next.sha256}</code>
      <small>最低宿主 {next.manifest.minimum_host} · {number(report.size!)} 字节 · {next.manifest.components.length} 个组件 · {capabilities} 项能力</small>
    </>}
    <p className="pkg-alert">{report.warning || '确认后可能执行组件发现。代码以目标服务账号运行，可访问文件与网络。请先核对来源、资源及权限。'}</p>
    <small>登记表第 {report.generation} 代 · 保留用户数据和已有绑定。{report.action === 'install'
      ? '初次安装默认停用，请在已登记插件中按组件启用和授权。' : next && '新增权限需单独核准。'}</small>
    {report.drain.length > 0 && <small>等待现有调用结束 {names(report.drain)}</small>}
    {components.map(change => {
      const before = current?.manifest.components.find(item => item.manifest.id === change.id)
      const after = next?.manifest.components.find(item => item.manifest.id === change.id)
      return <article className="pkg-diff" key={change.id} aria-label={'核对组件 ' + change.id}>
        <strong>{changes[change.action]} · {change.id}</strong>
        <Manifest member={(after || before)!} />
        <Diff title="权限" values={change.permissions} />
        <Diff title="依赖" values={change.requires} />
        <small>授权 {names(change.current_grants)} → {names(change.next_grants)}</small>
        <small>启用意图 {before ? change.enabled ? '启用' : '停用' : '未安装'} → {after ? change.next_enabled ? '启用' : '停用' : '移除'}</small>
        {change.bindings.map((b, i) => <small key={i}>绑定 {b.app || '全局'} / {b.instance || '全部实例'} · {b.capability}</small>)}
        {before && after && change.action === 'replace' && <details>
          <summary>对照原组件</summary><div className="pkg-group"><Manifest member={before} /></div>
        </details>}
      </article>
    })}
    {next && <Resources release={next} title="拟安装版本" />}
    {current && <Resources release={current} title="当前版本" />}
  </section>
}
