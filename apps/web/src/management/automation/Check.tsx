import { useState } from 'react'
import { record, type Fields } from '../../contracts'
import { reasons, type ProbeKind } from '../../probes'
import { Notice, time } from '../../ui'
import { useControl } from '../control'

// Keep only the structural evidence used by lmfpd. Raw samples, prompts,
// paths, error messages, provider details and extra metadata stay local.
const numeric = new Set(['count', 'repeat', 'index', 'requested_rounds', 'completed_rounds',
  'scored_rounds', 'used_outputs', 'probability', 'score'])
const models = new Set(['prediction', 'prediction_name', 'display_name', 'model'])
const objects = new Set(['request', 'analysis'])
const lists = new Set(['rounds', 'results', 'samples'])
const codes = new Set(['schema', 'state', 'probability_status'])
const populated = (v: unknown) => typeof v === 'string' && v.trim() ? 'present' : ''

export function evidence(report: unknown, depth = 0): Fields {
  if (!record(report) || depth > 7) throw new Error()
  const safe: Fields = {}
  for (const [key, value] of Object.entries(report)) {
    if (numeric.has(key)) safe[key] = typeof value === 'number' ? value : null
    if (models.has(key)) {
      if (value !== null && (typeof value !== 'string' || !/^[a-z0-9_.:/-]{1,160}$/i.test(value) ||
          /(?:^|\/)sk-/i.test(value))) throw new Error()
      safe[key] = value
    }
    if (codes.has(key)) safe[key] = typeof value === 'string' && /^[a-z0-9_-]{1,48}$/.test(value) ? value : ''
    if (objects.has(key)) safe[key] = value === null ? null : evidence(value, depth + 1)
    if (lists.has(key)) {
      if (!Array.isArray(value)) throw new Error()
      safe[key] = value.map(row => evidence(row, depth + 1))
    }
    if (key === 'cancelled') safe[key] = value !== false
    if (key === 'error') safe[key] = value == null ? null : true
    if (key === 'output' || key === 'text') safe[key] = populated(value)
    if (key === 'outputs') {
      if (!Array.isArray(value)) throw new Error()
      safe[key] = value.map(populated)
    }
  }
  return safe
}

export function Check({ kind }: { kind: ProbeKind }) {
  const { allowed, query } = useControl()
  const [model, select] = useState('')
  const [file, upload] = useState<File>()
  const [busy, wait] = useState(false)
  const [error, fail] = useState('')
  const [result, show] = useState('')
  const window = kind === 'kicker'

  async function check() {
    if (busy) return
    show('')
    fail('')
    wait(true)
    try {
      if (window) {
        const info = await query<Fields>('probes.window')
        if (info.network !== false || !Number.isSafeInteger(info.observed_at) || !Array.isArray(info.candidates) ||
            !info.candidates.every(n => Number.isSafeInteger(n))) throw new Error()
        show('采样于 ' + time(Number(info.observed_at)) + ' · 可用窗口 ' + info.candidates.length +
          (info.candidates.length ? ' · 重置于 ' + info.candidates.map(n => time(n)).join('、') : ''))
      } else {
        if (!file || file.size > 4 * 1024 * 1024) throw new Error()
        const report = evidence(JSON.parse(await file.text()))
        const request = { requested_model: model.trim(), report }
        if (new TextEncoder().encode(JSON.stringify(request)).length > 256 * 1024) throw new Error()
        const info = await query<Fields>('probes.inspect', request)
        if (info.network !== false || info.requested_model !== model.trim()) throw new Error()
        const reason = Object.hasOwn(reasons, String(info.reason)) ? reasons[info.reason as keyof typeof reasons] : '证据不足'
        show((info.status === 'match' ? '指纹匹配' : info.status === 'mismatch' ? '指纹不匹配' : '无法判定') +
          ' · ' + reason)
      }
    } catch {
      fail(window ? '无法核实窗口。请检查默认账号、检查器和最近五分钟内的有效配额观测。' :
        '未能判读。请核对模型、检查器及 JSON 格式。报告上限 4 MiB，提取后的证据上限 256 KiB。')
    } finally { wait(false) }
  }

  if (!allowed(window ? 'probes.window' : 'probes.inspect')) return <small>未授予只读检查权。</small>
  return <div className="stack">
    {!window && <>
      <p className="helper">仅发送报告中的模型、统计和完成状态给目标节点。不会发送样本原文或调用检测程序。</p>
      <label className="field">报告请求模型
        <input value={model} disabled={busy} onChange={e => { select(e.target.value); show('') }} />
      </label>
      <label className="field">已有指纹报告（JSON）
        <input type="file" accept=".json,application/json" disabled={busy}
          onChange={e => { upload(e.target.files?.[0]); show('') }} />
      </label>
    </>}
    <div>
      <button className="btn small" disabled={busy || (!window && (!model.trim() || !file))} onClick={() => void check()}>
        {window ? '检查已有配额窗口' : '判读已有指纹报告'}
      </button>
    </div>
    {error && <Notice>{error}</Notice>}
    {result && <output>{result} · 未发起模型请求</output>}
  </div>
}
