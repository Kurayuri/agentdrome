import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Play, Plus, RotateCcw, Square, Trash2 } from 'lucide-react'
import { Empty, Notice, Panel, Pending, time } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { Connection } from './Connection'
import { catalog, granted, target, type Account, type Instance, type List, type Mode } from './types'

function Create({ workspaces, accounts }: { workspaces: string[]; accounts: Account[] }) {
  const { preview } = useControl()
  const [name, setName] = useState('')
  const [mode, setMode] = useState<Mode>('interactive')
  const [model, setModel] = useState('')
  const [workspace, setWorkspace] = useState('')
  const [selected, setSelected] = useState('')
  const valid = accounts.filter(a => a.bound)
  const account = selected ? valid.find(a => a.id === selected) : valid.find(a => a.selected) ?? valid[0]
  const folder = workspace || (workspaces.includes('default') ? 'default' : workspaces[0])
  const supported = !model || (/^[A-Za-z0-9_:][A-Za-z0-9_:./-]{0,159}$/.test(model)
    && !model.startsWith('sk-') && !model.includes('//') && !model.includes('..'))
  const ready = name.trim() && new TextEncoder().encode(name.trim()).length <= 128
    && account && workspaces.includes(folder) && supported

  if (!valid.length) return <Notice>请先在「官方登录」中完成 Codex 授权、核实并选择一个受管账号。</Notice>
  if (!workspaces.length) return <Notice>目标没有可用的受信工作目录，请核对部署时指定的工作区和权限。</Notice>
  return (
    <form className="grid min-w-0 gap-3 rounded-xl border border-slate-200 bg-slate-50 p-4"
      aria-label="创建受管实例" onSubmit={event => {
        event.preventDefault()
        if (!ready || !account) return
        void preview('instances.create', { app: 'codex', name: name.trim(), account_id: account.id,
          account_revision: account.revision, workspace: folder, mode, model: model || undefined },
        () => setName(''))
      }}>
      <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
        <label className="field min-w-0">实例名称
          <input maxLength={128} value={name} autoComplete="off" onChange={e => setName(e.target.value)}
            placeholder="例如，文档校对" />
        </label>
        <label className="field min-w-0">应用
          <select defaultValue="codex">
            <option value="codex">Codex CLI</option>
            <option disabled>Antigravity 暂无独立账号验证</option>
          </select>
        </label>
        <label className="field min-w-0">受管账号
          <select value={account?.id ?? ''} onChange={e => setSelected(e.target.value)}>
            {!account && <option value="">请重新选择账号</option>}
            {valid.map(a => <option key={a.id} value={a.id}>{a.name} · {a.id.slice(0, 8)}</option>)}
          </select>
        </label>
        <label className="field min-w-0">工作目录
          <select value={folder} onChange={e => setWorkspace(e.target.value)}>
            {workspaces.map(w => <option key={w}>{w}</option>)}
          </select>
        </label>
        <label className="field min-w-0">运行方式
          <select value={mode} onChange={e => setMode(e.target.value as Mode)}>
            <option value="interactive">交互式 CLI</option>
            <option value="background">后台服务</option>
          </select>
        </label>
        <label className="field min-w-0">实例模型
          <input value={model} placeholder="留空沿用客户端默认模型" maxLength={160} autoComplete="off"
            onChange={e => setModel(e.target.value)} />
        </label>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <small>{!supported ? '请填写有效的模型 ID。' : mode === 'interactive'
          ? '交互只发送文字，禁用命令执行。断开后可重连，重启会清空临时输出。'
          : '后台服务保持客户端运行，不接收文字消息，不会主动发起模型请求。'}</small>
        <button className="btn primary" disabled={!ready}><Plus size={15} />创建实例</button>
      </div>
    </form>
  )
}

const reasons: Record<string, string> = {
  changed: '授权或目标已改变',
  unsupported: '客户端协议不兼容',
  unconfirmed: '消息未获确认，请勿自动重试',
  timeout: '已超过本轮时限',
  exited: '客户端自行退出',
  stopped: '已停止',
}

function Card({ item, account }: { item: Instance; account?: Account }) {
  const { allowed, preview, scopes } = useControl()
  const control = granted(scopes, 'instances.control', item.id)
  const manage = granted(scopes, 'instances.manage', item.id)
  const { run } = item
  const state = !run ? '未启动' : run.running ? run.busy ? '正在处理' : '运行中'
    : reasons[run.reason ?? ''] ?? '已退出'
  const action = (id: string) => () => void preview('instances.' + id, target(item))
  return (
    <article aria-label={item.name} className="grid min-w-0 gap-3 rounded-xl border border-slate-200 p-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="grid min-w-0 gap-1 [overflow-wrap:anywhere]">
          <div className="flex flex-wrap items-center gap-2">
            <strong>{item.name}</strong>
            <span className={run?.running ? 'text-sm text-emerald-700' : 'text-sm text-slate-600'}>{state}</span>
          </div>
          <small>Codex · {item.mode === 'interactive' ? '交互式 CLI' : '后台服务'} · 工作目录 {item.workspace}</small>
          <small>{run?.proxy ? '本次代理' : '账号 ' + (account?.name ?? item.account_id)} · {run?.model || item.model || '客户端默认模型'}</small>
          <small className="mono">实例 {item.id}</small>
          {run && <small>PID {run.pid} · {time(run.started_at, false)} 启动
            {run.stopped_at && <> · {time(run.stopped_at, false)} 退出
              {run.exit_code !== null ? ' · 退出码 ' + run.exit_code : run.signal !== null ? ' · 信号 ' + run.signal : ' · 退出状态未知'}</>}
          </small>}
        </div>
        <div className="flex flex-wrap gap-2">
          {run?.running ? <>
            <button className="btn small" disabled={!control || !allowed('instances.restart')} onClick={action('restart')}>
              <RotateCcw size={14} />重启</button>
            <button className="btn small" disabled={!control || !allowed('instances.stop')} onClick={action('stop')}>
              <Square size={14} />停止</button>
          </> : <>
            <button className="btn small primary" disabled={!control || !allowed('instances.start')} onClick={action('start')}>
              <Play size={14} />启动</button>
            <button className="btn small" disabled={!manage || !allowed('instances.delete')} onClick={action('delete')}>
              <Trash2 size={14} />删除</button>
          </>}
        </div>
      </div>
      {run && <Connection key={run.id} item={item} run={run} />}
    </article>
  )
}

function Contents() {
  const { node, query, allowed, scopes } = useControl()
  const broad = granted(scopes, 'instances.read')
  const named = (scopes ?? []).filter(s => s.startsWith('instances.read:codex:'))
    .map(s => s.slice('instances.read:codex:'.length)).filter(id => /^[0-9a-f-]{36}$/.test(id))
  const create = broad && allowed('instances.create') && granted(scopes, 'instances.manage')
  const login = allowed('login.list') && granted(scopes, 'login.read')
  const list = useQuery({
    queryKey: ['management', node.id, 'instances', scopes],
    queryFn: async ({ signal }) => {
      if (broad) return catalog(await query<List>('instances.list', { app: 'codex' }, signal))
      // A limited grant does not authorize enumerating the app's other IDs.
      const instances: Instance[] = []
      for (const instance of named) {
        const result = catalog(await query<List>('instances.list', { app: 'codex', instance }, signal))
        instances.push(...result.instances.filter(row => row.id === instance))
      }
      return { instances, workspaces: [] }
    },
    enabled: allowed('instances.list'),
    staleTime: 0, gcTime: 0, retry: false, refetchOnWindowFocus: false,
    refetchInterval: data => !data.state.error && data.state.data?.instances.some(i => i.run?.running) ? 3500 : false,
  })
  const logins = useQuery({
    queryKey: ['management', node.id, 'instances-accounts', scopes],
    queryFn: async ({ signal }) => {
      const result = await query<{ accounts: Account[] }>('login.list', { app: 'codex' }, signal)
      if (!Array.isArray(result?.accounts)) throw new Error('无法读取受管账号')
      return result.accounts
    },
    enabled: login,
    staleTime: 0, gcTime: 0, retry: false, refetchOnWindowFocus: false,
  })
  if (!allowed('instances.list')) return <Notice>目标未委托实例查看权限。</Notice>
  if (list.error) return <Notice>{managementError(list.error)}</Notice>
  if (!list.data) return <Pending />
  const { instances, workspaces } = list.data
  return (
    <div className="grid min-w-0 gap-4 p-4">
      {create && (!login ? <Notice>创建实例还需查看已绑定的受管账号。</Notice>
        : logins.error ? <Notice>{managementError(logins.error)}</Notice>
          : logins.data ? <Create workspaces={workspaces} accounts={logins.data} /> : <Pending />)}
      {!instances.length ? <Empty title="尚无受管实例">这里只显示由你在当前目标创建的实例。</Empty>
        : instances.map(item => <Card key={item.id} item={item}
          account={login ? logins.data?.find(a => a.id === item.account_id) : undefined} />)}
    </div>
  )
}

export function Instances() {
  const { node } = useControl()
  return <Panel title="受管实例" label="受管实例"><Contents key={node.id} /></Panel>
}
