import { useState } from 'react'
import type { Diagnostics, ExecutionCounts, ScriptStatus } from '../../contracts'
import { Notice, number } from '../../ui'
import { category, failures, modes, runtimes, states, validMetrics, validScripts, type ScriptRetry } from './diagnostics-model'
import './diagnostics.css'

function Counter({ row }: { row: ExecutionCounts }) {
  const runtime = runtimes[row.runtime]
  const errors = Object.keys(failures).filter(code => row.errors[code])
  const label = row.plugin ? '插件调用 ' + row.plugin + ' · ' + runtime : '运行时 ' + runtime
  return <article className="diag-counter" aria-label={label}>
    <div className="diag-heading">
      <strong>{row.plugin || runtime}</strong>
      {row.plugin && <small>{runtime}</small>}
    </div>
    <dl>
      <div><dt>调用</dt><dd>{number(row.calls)}</dd></div>
      <div><dt>活动</dt><dd>{number(row.active)}</dd></div>
      <div><dt>成功</dt><dd>{number(row.succeeded)}</dd></div>
      <div><dt>失败</dt><dd className={row.failed ? 'diag-error' : ''}>{number(row.failed)}</dd></div>
      <div><dt>重启</dt><dd>{number(row.restarts)}</dd></div>
      <div><dt>平均耗时</dt><dd>{row.succeeded + row.failed ? number(row.average_us) + ' μs' : '—'}</dd></div>
    </dl>
    <div className="diag-heading">
      <small>最近错误 · {category(row.last_error)}</small>
      {!!errors.length && <details>
        <summary>失败分类</summary>
        {errors.map(code => <span key={code}>{failures[code]} {number(row.errors[code])}</span>)}
      </details>}
    </div>
  </article>
}

const pageSize = 12

function Statistics({ data }: { data: NonNullable<Diagnostics['metrics']> }) {
  const [text, setText] = useState('')
  const [runtime, select] = useState('')
  const [offset, setOffset] = useState(0)
  const filtered = data.plugins.filter(row => (!runtime || runtime === row.runtime) &&
    row.plugin?.toLowerCase().includes(text.trim().toLowerCase()))
  const start = offset < filtered.length ? offset : 0
  return <>
    <section aria-label="运行时统计">
      <h3>按运行时</h3>
      <small>本次宿主运行期间累计。依赖调用、预演与执行分别计次。平均耗时只统计已结束的调用。</small>
      {data.runtimes.map(row => <Counter key={row.runtime} row={row} />)}
    </section>
    <section aria-label="插件统计">
      <h3>按插件</h3>
      {!!(data.omitted_calls || data.omitted_restarts) && <Notice>
        明细已达上限。另有 {number(data.omitted_calls)} 次调用、{number(data.omitted_restarts)} 次重启只计入运行时汇总。
      </Notice>}
      {!data.plugins.length ? <small>尚无插件调用或重启记录。</small> : <>
        <div className="diag-tools">
          <input aria-label="按插件标识筛选诊断" type="search" placeholder="筛选插件标识" value={text}
            onChange={e => { setText(e.currentTarget.value); setOffset(0) }} />
          <select aria-label="筛选运行时" value={runtime} onChange={e => { select(e.currentTarget.value); setOffset(0) }}>
            <option value="">全部运行时</option>
            {Object.entries(runtimes).map(([key, name]) => <option key={key} value={key}>{name}</option>)}
          </select>
          <small>{filtered.length ? '共 ' + filtered.length + ' 项' : '未找到匹配的插件记录。'}</small>
        </div>
        {filtered.slice(start, start + pageSize).map(row =>
          <Counter key={row.runtime + '/' + row.plugin} row={row} />)}
        {filtered.length > pageSize && <div className="diag-tools">
          <button className="btn small" disabled={!start} onClick={() => setOffset(start - pageSize)}>上一页</button>
          <span>第 {start / pageSize + 1} / {Math.ceil(filtered.length / pageSize)} 页</span>
          <button className="btn small" disabled={start + pageSize >= filtered.length}
            onClick={() => setOffset(start + pageSize)}>下一页</button>
        </div>}
      </>}
    </section>
  </>
}

function Guidance({ row }: { row: ScriptStatus }) {
  switch (row.state) {
    case 'waiting_runtime': return <span>请在目标设备核对 Node.js 24 与 Cordis 运行时文件，修复后再重试。</span>
    case 'waiting_service': return <span>请在依赖视图核对依赖、绑定与授权。</span>
    case 'paused': return <span>自动恢复已暂停。请排查启动错误后再手动重试。</span>
    case 'backoff': return <span>本次检查时距离自动重启约 {number(row.retry_in_ms ?? undefined)} 毫秒。</span>
    default: return null
  }
}

function Scripts({ data, retry }: { data: NonNullable<Diagnostics['scripts']>; retry?: ScriptRetry }) {
  const { generation, mode } = data
  return <section aria-label="脚本恢复">
    <h3>脚本恢复</h3>
    <small>{modes[mode]} · 登记表第 {generation} 代</small>
    {!data.plugins.length ? <small>当前没有受管脚本记录。</small> : <>
      <small>异常退出后按 1、2、4 秒自动重试，稳定运行一分钟后重置次数。不会重发中断的调用。</small>
      {data.plugins.map(row => <article className="diag-worker" key={row.plugin} aria-label={'脚本 ' + row.plugin}>
        <div className="diag-heading">
          <strong>{row.plugin}</strong>
          <span className={row.state === 'ready' ? 'diag-ready' : 'diag-error'}>{states[row.state]}</span>
        </div>
        <small>第 {row.generation} 代 · {number(row.scopes)} 个作用域 · 已自动重试 {row.attempts} 次</small>
        <small>最近错误 · {category(row.last_error, true)}</small>
        <Guidance row={row} />
        {mode === 'service' && row.retryable && row.generation === generation &&
          (row.state === 'paused' || row.state === 'waiting_runtime') && retry?.enabled.has(row.plugin) &&
          <button className="btn small" onClick={() => retry.run(row.plugin, generation)}>预演手动重试</button>}
      </article>)}
    </>}
  </section>
}

export default function RuntimeDiagnostics({ data, retry }: { data: Diagnostics; retry?: ScriptRetry }) {
  return <section className="run-diagnostics" aria-label="运行诊断">
    <h2>运行诊断</h2>
    {data.scripts && (validScripts(data.scripts) ? <Scripts data={data.scripts} retry={retry} /> :
      <Notice>脚本状态不完整，无法重试。请重新检查。</Notice>)}
    {data.metrics && (validMetrics(data.metrics) ? <Statistics data={data.metrics} /> :
      <Notice>运行统计不完整，请核对目标版本后重新检查。</Notice>)}
  </section>
}
