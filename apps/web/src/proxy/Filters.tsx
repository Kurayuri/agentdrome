import { useState } from 'react'
import { appName } from '../contracts'
import { useIdentity } from '../identity/Identity'
import { Notice } from '../ui'
import {
  compatibleStage,
  sameFilter,
  stages,
  stageRisk,
  stageTitle,
  type Filter,
  type Stage,
} from './filterPlan'

const examples = {
  request: {
    id: 'filter-store',
    effect: '仅支持 Codex Responses 和 Chat Completions，将顶层 store 设为 false。',
  },
  privacy: { id: 'filter-metadata', effect: '仅移除部分顶层元数据，消息中的敏感信息仍会发给上游。' },
  event: { id: 'filter-events', effect: '逐条检查 SSE 事件，保留原有内容。' },
}

function Scope({ item }: { item: Filter }) {
  const example = examples[item.stage]
  return (
    <div className="stack">
      <small>
        {item.id} v{item.version} · {item.timeout_ms} 毫秒 · 超时或失败即中止
      </small>
      <small>
        {stageRisk[item.stage]}
        {item.id === example.id && '示例实现' + example.effect}
      </small>
      <small className="mono">内容摘要 · {item.digest}</small>
    </div>
  )
}

export function FilterSummary({ items, failure }: { items: Filter[]; failure?: Stage | null }) {
  if (!items.length) return null
  return (
    <details className="min-w-0 rounded-md bg-slate-50 px-3 py-2">
      <summary className="text-sm font-medium [overflow-wrap:anywhere]">
        处理顺序 · {items.map((item) => stageTitle[item.stage]).join(' → ')}
        {failure && ' · ' + stageTitle[failure] + '失败'}
      </summary>
      {items.map((item) => (
        <div key={item.stage} className="mt-2">
          <strong>{stageTitle[item.stage]}</strong>
          <Scope item={item} />
        </div>
      ))}
    </details>
  )
}

function Install({ app, stage }: { app: string; stage: Stage }) {
  const { id, effect } = examples[stage]
  const bind = 'agentdrome plugin bind gateway.filter.' + stage + ' ' + id + ' --app ' + app
  return (
    <details className="min-w-0">
      <summary className="helper">{stageTitle[stage]} · 安装与绑定示例</summary>
      <small>{effect}仅在本机安装已核实来源的插件。先核对绑定预览，再执行最后一行。</small>
      <pre className="mono mt-1 whitespace-pre-wrap rounded bg-white p-2 [overflow-wrap:anywhere]">
        {[
          'agentdrome plugin install ./agentdrome-' + id + ' --trust',
          'agentdrome plugin enable ' + id + ' --apply',
          bind,
          bind + ' --apply',
        ].join('\n')}
      </pre>
    </details>
  )
}

export function FilterEditor({
  app,
  protocol,
  builtin,
  available,
  selected,
  onChange,
}: {
  app: string
  protocol?: string
  builtin: boolean
  available: Filter[]
  selected: Filter[]
  onChange: (filters: Filter[]) => void
}) {
  const [open, setOpen] = useState(false)
  const { admin } = useIdentity()
  if (admin) return (
    <div className="stack">
      <FilterSummary items={selected} />
      <small>请在管理中心 → 插件与套件中为 {appName(app)} 安装并绑定处理器，再到「正文访问」逐阶段核准或撤回授权。</small>
    </div>
  )
  const expanded =
    open ||
    selected.some(
      (f) => !available.some((p) => sameFilter(f, p)) || !builtin || !compatibleStage(f.stage, app, protocol),
    )
  return (
    <div className="grid min-w-0 grid-cols-1 gap-2 rounded-md bg-slate-50 px-3 py-2">
      <button
        type="button"
        className="text-left text-sm font-medium"
        aria-expanded={expanded}
        onClick={() => setOpen(!open)}
      >
        {expanded ? '▾' : '▸'} 可选处理阶段 ·{' '}
        {selected.length ? '已选 ' + selected.length + ' 项' : '全部关闭'}
      </button>
      {expanded && (
        <>
          <small>
            仅支持内置 gateway。每项单独授权，按下列顺序执行，可跳过。安装和绑定不会授予原文访问权。
          </small>
          {!protocol ? (
            <small>请先选择本机供应商。</small>
          ) : (
            !builtin && <Notice>无法确认当前协议使用内置 gateway，请核对协议绑定。</Notice>
          )}
          {stages.map((stage, i) => {
            const choice = available.find((f) => f.stage === stage)
            const saved = selected.find((f) => f.stage === stage)
            const supports = compatibleStage(stage, app, protocol)
            const occupied = selected.some((f) => f.stage !== stage && f.id === choice?.id)
            const allowed = !!choice && builtin && supports && !occupied
            const stale = saved && (!allowed || !sameFilter(saved, choice))
            const item = saved ?? choice
            return (
              <div className="grid min-w-0 grid-cols-1 gap-1 border-t border-slate-200 pt-2" key={stage}>
                <label className="check-field text-sm">
                  <input
                    type="checkbox"
                    aria-label={appName(app) + ' ' + stageTitle[stage]}
                    checked={!!saved}
                    disabled={!saved && !allowed}
                    onChange={(e) => {
                      setOpen(true)
                      const next = selected.filter((f) => f.stage !== stage)
                      if (e.target.checked && allowed) next.push(choice)
                      onChange(next.sort((a, b) => stages.indexOf(a.stage) - stages.indexOf(b.stage)))
                    }}
                  />
                  {i + 1}. {stageTitle[stage]}
                </label>
                {item && <Scope item={item} />}
                {stale && <Notice>此项授权已失效或与协议不兼容。请取消勾选，需要时重新选择当前实现。</Notice>}
                {occupied && <small>同一插件只能授权给一个阶段。</small>}
                {!supports && <small>请求转换仅适用于 Codex Responses 和 Chat Completions。</small>}
                {!choice && (
                  <>
                    <small>未发现已启用、绑定且符合权限要求的实现。</small>
                    {(stage !== 'request' || app === 'codex') && <Install app={app} stage={stage} />}
                  </>
                )}
              </div>
            )
          })}
        </>
      )}
    </div>
  )
}

export function FilterApproval({
  items,
  approved,
  onChange,
}: {
  items: Filter[]
  approved: Stage[]
  onChange: (stages: Stage[]) => void
}) {
  return (
    <fieldset className="grid min-w-0 grid-cols-1 gap-3 rounded-lg border border-amber-200 bg-amber-50 p-3">
      <legend className="px-1 font-medium">逐项核对原文访问授权</legend>
      <small>以下阶段按顺序处理该代理的所有候选。只确认你信任的实现。任一阶段出错都将中止处理。</small>
      {items.map((item, i) => (
        <div className="grid min-w-0 grid-cols-1 gap-1" key={item.stage}>
          <strong>
            {i + 1}. {stageTitle[item.stage]}
          </strong>
          <Scope item={item} />
          <label className="check-field text-sm">
            <input
              type="checkbox"
              checked={approved.includes(item.stage)}
              onChange={(e) =>
                onChange(
                  e.target.checked ? [...approved, item.stage] : approved.filter((s) => s !== item.stage),
                )
              }
            />
            允许{stageTitle[item.stage]}插件读取原文
          </label>
        </div>
      ))}
    </fieldset>
  )
}
