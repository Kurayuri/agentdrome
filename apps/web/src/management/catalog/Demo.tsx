import { useState } from 'react'
import { Notice, Pending, time } from '../../ui'
import { Gate, useAccess, useReport } from './shared'

export const demoApp = 'delegation-demo'
type Program = { available: false } | { available: true; sha256: string; generation: number }
type Pin = { sha256: string; generation: number }
type State = {
  revision: number
  online: boolean
  clock_skew: boolean
  state: string
  revocation?: 'confirmed' | 'unconfirmed'
  grant?: { scope: string; reference: string; issued_at: number; expires_at: number }
}
type Audit = { revision: number; entries: { revision: number; action: string; state: string; at: number; decision?: string }[] }

const terms: Record<string, string> = {
  active: '授权有效', absent: '尚未授权', revoked: '已撤销', expired: '已到期', wrong_scope: '超出范围',
  invalid_grant: '授权无效', wrong_audience: '目标不一致', not_yet_valid: '尚未生效', unverified: '无法核实',
  clock_rollback: '时钟异常', 'demo.profile': '虚构资料', 'demo.usage': '合成用量',
  'delegation.issue': '签发', 'delegation.exercise': '试用', 'delegation.simulate': '模拟变化', 'delegation.revoke': '撤销',
}
const label = (id: string) => terms[id] ?? '未知'

function Session({ pin }: { pin: Pin }) {
  const { preview, allowed, refresh } = useAccess(demoApp)
  const [scope, choose] = useState('demo.profile')
  const [ttl, change] = useState('300')
  const [show, expand] = useState(false)
  const [message, note] = useState('')
  const status = useReport<State>(demoApp, 'demo.status', pin)
  const history = useReport<Audit>(demoApp, 'demo.audit', pin, show)
  const data = status?.data
  if (status?.failed) return <Notice>无法核实目标演练程序。请核对启用状态、程序摘要和委托。</Notice>
  if (!data) return <Pending />
  const input = { ...pin, app: demoApp, revision: data.revision }
  const seconds = Number(ttl)
  const issue = data.online && !data.clock_skew && data.revocation !== 'unconfirmed' &&
    ['absent', 'expired', 'revoked'].includes(data.state) && Number.isInteger(seconds) && seconds >= 5 && seconds <= 900
  const revoke = data.grant && data.revocation !== 'confirmed' && (data.online || !data.revocation)
  function run(action: string, args = {}) {
    note('')
    void preview(action, { ...input, ...args }, result => {
      if (result.decision) {
        note(result.decision === 'active' ? scope === 'demo.profile' ? '已允许 · 演练用户' : '已允许 · 合成请求 3 次'
          : '已拒绝 · ' + label(String(result.decision)))
      }
    })
  }
  return <>
    <div className="flex flex-wrap items-center gap-3">
      <strong>修订 {data.revision} · {label(data.state)} · {data.online ? '模拟在线' : '模拟离线'}</strong>
      <button className="btn small" onClick={() => { note(''); refresh() }}>核实演练状态</button>
    </div>
    {data.grant && <small>{label(data.grant.scope)} · {time(data.grant.issued_at)} 至 {time(data.grant.expires_at)}
      {' · '}{data.grant.reference}</small>}
    {data.revocation === 'unconfirmed' && <Notice>目标已停止使用。模拟重连后需再次确认撤销。</Notice>}
    {message && <strong role="status">{message}</strong>}
    {allowed('demo.issue') ? <>
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="field">演练范围
          <select value={scope} onChange={event => choose(event.target.value)}>
            <option value="demo.profile">虚构资料</option>
            <option value="demo.usage">合成用量</option>
          </select>
        </label>
        <label className="field">演练期限（秒）<input value={ttl} type="number" min={5} max={900}
          onChange={event => change(event.target.value)} /></label>
      </div>
      <div className="flex flex-wrap gap-2">
        <button className="btn primary" disabled={!issue} onClick={() => run('demo.issue', { scope, ttl_seconds: seconds })}>签发模拟委托</button>
        <button className="btn" onClick={() => run('demo.exercise', { scope })}>试用所选范围</button>
        <button className="btn" disabled={!revoke} onClick={() => run('demo.revoke')}>撤销模拟委托</button>
        <button className="btn" onClick={() => run('demo.simulate', { event: data.online ? 'disconnect' : 'reconnect' })}>
          {data.online ? '模拟断开' : '模拟重连'}
        </button>
        <button className="btn" disabled={!data.grant || data.state === 'revoked'}
          onClick={() => run('demo.simulate', { event: 'provider_revoke' })}>模拟提供方撤销</button>
      </div>
    </> : <small>仅获准查看演练记录。</small>}
    <div><button className="btn small" aria-expanded={show} onClick={() => expand(!show)}>演练历史</button></div>
    {show && (history?.failed ? <Notice>无法读取演练历史。</Notice> : !history?.data ? <Pending /> :
      history.data.revision !== data.revision ? <Notice>演练状态已变化，请重新核实。</Notice> :
        history.data.entries.length === 0 ? <small>尚无演练记录</small> :
          history.data.entries.map(row => <small key={row.revision}>
            {time(row.at)} · 修订 {row.revision} · {label(row.action)} · {label(row.decision ?? row.state)}
          </small>))}
  </>
}

export function Demo() {
  const { node } = useAccess(demoApp)
  const program = useReport<Program>(demoApp, 'demo.info')
  const [chosen, select] = useState('')
  const data = program?.data
  const id = data?.available ? data.sha256 + ':' + data.generation : ''
  return <section className="panel grid min-w-0 gap-3 p-4" aria-label="离线模拟委托">
    <h2>委托演练 · {node.name}</h2>
    <p>仅使用目标节点的合成数据，限期 5 至 900 秒。演练不会改变实际的账号、配对、中心分配或网络。</p>
    {program?.failed ? <Notice>无法核实目标演练程序。</Notice> : !data ? <Pending /> : !data.available ?
      <small>目标尚未启用 delegation-demo。可在“插件与套件”中核准、安装并启用该可选程序。</small> : <>
        <small className="mono break-all">delegation-demo · SHA-256 {data.sha256}</small>
        {chosen === id ? <Gate><Session key={id} pin={{ sha256: data.sha256, generation: data.generation }} /></Gate> :
          <div><button className="btn" onClick={() => select(id)}>读取演练状态</button></div>}
      </>}
  </section>
}
