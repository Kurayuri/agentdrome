import { useState } from 'react'
import { Notice, Pending } from '../../../ui'
import { useAccess, useReport, type App } from '../shared'
import { servers, status, useParsed, useShared, type Server } from './model'

function Edit({ app, item, close }: { app: App; item?: Server; close(): void }) {
  const { node, local, preview } = useAccess(app)
  const [stdio, choose] = useState(item?.transport === 'stdio')
  const localReferences = node.id === local.id && app === 'codex'
  return <form className="panel grid gap-3 p-4" aria-label="MCP 登记" autoComplete="off" onSubmit={event => {
    event.preventDefault()
    const form = new FormData(event.currentTarget)
    const command = form.get('command')
    const url = form.get('url')
    const bearer = form.get('bearer')
    const env = String(form.get('env') ?? '').split(/[,，]/).map(key => key.trim()).filter(Boolean)
    void preview('projects.mcp_save', {
      app, id: form.get('id'), revision: item?.revision ?? 0,
      ...stdio ? { transport: 'stdio', command, ...env.length ? { env_vars: env } : {} }
        : { transport: 'http', url, ...bearer ? { bearer_token_env_var: bearer } : {} },
    }, close)
  }}>
    <label className="field">服务 ID<input name="id" readOnly={!!item} defaultValue={item?.id} required
      pattern="[a-z][a-z0-9_\-]{0,39}" placeholder="research-docs" /></label>
    <label className="field">服务传输方式<select value={stdio ? 'stdio' : 'http'} onChange={e => choose(e.target.value === 'stdio')}>
      <option value="http">HTTP</option><option value="stdio">标准输入输出</option>
    </select></label>
    {stdio ? <label className="field">已安装的 MCP 程序名
      <input name="command" pattern="mcp-[a-z][a-z0-9_\-]{0,39}" defaultValue={item?.command} required placeholder="mcp-docs" />
    </label> : <label className="field">MCP 服务地址
      <input name="url" type="url" maxLength={320} defaultValue={item?.url} required placeholder="https://docs.example.org/mcp" />
    </label>}
    {localReferences ? stdio ?
      <label className="field">MCP_ 环境变量名（逗号分隔）<input name="env" defaultValue={item?.env_vars.join(', ')} /></label> :
      <label className="field">MCP_ 令牌变量名<input name="bearer" pattern="MCP_[A-Z][A-Z0-9_]{0,58}" defaultValue={item?.bearer_token_env_var} /></label> :
      <small>环境变量引用仅限在目标本机的 Codex 目录登记。</small>}
    <small>只登记受信服务，禁止填入密钥、命令参数或路径。保存不会启动服务或联网。</small>
    <div className="flex gap-2">
      <button className="btn primary">预演登记</button>
      <button type="button" className="btn" onClick={close}>放弃登记</button>
    </div>
  </form>
}

function Check({ app, item }: { app: App; item: Server }) {
  const check = useReport<{ evidence: string; reason: string; supported: boolean }>(app, 'projects.mcp_check',
    { id: item.id, revision: item.revision })
  const observed = useReport<{ status: string; revision: number }>(app, 'projects.mcp_status', { id: item.id })
  if (check?.failed || observed?.failed || observed?.data && observed.data.revision !== item.revision)
    return <Notice>目录或客户端已改变，请重新核对。</Notice>
  if (!check?.data || !observed?.data) return <Pending />
  return <small role="status">{!check.data.supported || check.data.reason ? '服务不可用' :
    check.data.evidence === 'url_format' ? '地址格式通过' : '本机程序已核实'} · {status[observed.data.status] ?? '待核对'} · 未连接或启动服务</small>
}

export function Servers({ app }: { app: App }) {
  const { allowed, preview, node, local } = useAccess(app)
  const shared = useShared(app)
  const result = useParsed(app, 'projects.mcp_list', servers)
  const [editing, edit] = useState('')
  const [checked, check] = useState('')
  if (result.failed) return <Notice>无法读取 MCP 目录。</Notice>
  if (!result.data) return <Pending />
  return <>
    <div><button className="btn" disabled={!shared || !allowed('projects.mcp_save')} onClick={() => edit('+')}>登记服务</button></div>
    {editing === '+' && <Edit app={app} close={() => edit('')} />}
    {!result.data.length && <small>尚未登记 MCP 服务。</small>}
    {result.data.map(item => {
      const pin = { app, id: item.id, revision: item.revision }
      const apply = allowed('projects.mcp_sync')
      const removable = item.managed && (!item.enabled || item.status === 'missing')
      const conflict = ['modified', 'unmanaged', 'unsafe_file', 'invalid_config'].includes(item.status)
      const env = !!item.bearer_token_env_var || !!item.env_vars.length
      const sync = (action: string) => void preview('projects.mcp_sync', { ...pin, action })
      return <article key={item.id} className="panel grid gap-2 p-4" aria-label={item.id}>
        <strong>{item.id} · 修订 {item.revision} · {status[item.status] ?? '待核对'}</strong>
        <div>{item.url || item.command}{env && ' · 引用本机环境变量'}</div>
        {!item.supported && <Notice>当前应用不支持此定义。原有受管配置仍可单独停用。</Notice>}
        {editing === item.id ? <Edit app={app} item={item} close={() => edit('')} /> :
          <div className="flex flex-wrap gap-2">
            <button className="btn small" onClick={() => check(checked === item.id ? '' : item.id)}>检查可用性</button>
            <button className="btn small" disabled={!shared || !allowed('projects.mcp_save') || env && (node.id !== local.id || app !== 'codex')}
              onClick={() => edit(item.id)}>编辑服务</button>
            {item.supported && (!item.enabled || item.updated) && <button className="btn small" disabled={!apply || conflict}
              onClick={() => sync('enable')}>{item.updated ? '同步新版本' : '同步并启用'}</button>}
            {item.enabled && <button className="btn small" disabled={!apply || conflict} onClick={() => sync('disable')}>停用</button>}
            {removable && <button className="btn small" disabled={!apply || conflict} onClick={() => sync('remove')}>移除配置</button>}
            {item.detachable && <button className="btn small" disabled={!apply} onClick={() => sync('detach')}>解除托管</button>}
            {item.receipt && <button className="btn small" disabled={conflict || !allowed('projects.mcp_rollback')}
              onClick={() => void preview('projects.mcp_rollback', { app, id: item.id, receipt: item.receipt })}>回退配置</button>}
            {!item.managed && <button className="btn small" disabled={!shared || !allowed('projects.mcp_remove')}
              onClick={() => void preview('projects.mcp_remove', pin)}>删除登记</button>}
          </div>}
        {checked === item.id && <Check app={app} item={item} />}
      </article>
    })}
  </>
}
