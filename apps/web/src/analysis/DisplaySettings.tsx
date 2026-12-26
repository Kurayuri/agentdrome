import { useState, type FormEvent } from 'react'
import { findAction } from '../contracts'
import { useDashboard } from '../dashboard'
import { Modal, Notice } from '../ui'
import {
  hasTarget,
  normalize,
  operations,
  projections,
  type Display,
  type Mapping,
  type Rule,
  type useDisplay,
} from './display'

function MapRows({
  name,
  rows,
  update,
}: {
  name: '节点' | '模型'
  rows: Mapping[]
  update: (v: Mapping[]) => void
}) {
  function patch(i: number, values: Partial<Mapping>) {
    update(rows.map((m, j) => (j === i ? { ...m, ...values } : m)))
  }
  return (
    <>
      <button
        type="button"
        className="link"
        disabled={rows.length >= 256}
        onClick={() => update([...rows, { id: '' }])}
      >
        添加{name}映射
      </button>
      {rows.map((m, i) => (
        <div className="report-fields report-map" key={i}>
          <label className="field">
            {name === '节点' ? '原始节点 ID' : '归类后的模型名'}
            <input required value={m.id} onChange={(e) => patch(i, { id: e.target.value })} maxLength={256} />
          </label>
          <label className="field">
            显示名
            <input
              value={m.name ?? ''}
              onChange={(e) => patch(i, { name: e.target.value })}
              maxLength={256}
              placeholder="保留原名"
            />
          </label>
          <label className="field">
            排序值
            <input
              type="number"
              value={m.order ?? ''}
              onChange={(e) =>
                patch(i, { order: e.target.value === '' ? undefined : Number(e.target.value) })
              }
              placeholder="按费用"
            />
          </label>
          <div className="report-options">
            <label className="check-field">
              <input
                type="checkbox"
                checked={!!m.hidden}
                onChange={(e) => patch(i, { hidden: e.target.checked })}
              />
              隐藏
            </label>
            <button type="button" className="link" onClick={() => update(rows.filter((_, j) => i !== j))}>
              移除
            </button>
          </div>
        </div>
      ))}
    </>
  )
}

function Rules({ rows, update }: { rows: Rule[]; update: (v: Rule[]) => void }) {
  function patch(i: number, values: Partial<Rule>) {
    update(rows.map((m, j) => (j === i ? { ...m, ...values } : m)))
  }
  return (
    <>
      {rows.map((r, i) => (
        <div key={i} className="report-fields report-map">
          <label className="field">
            规则 {i + 1}
            <select
              value={r.kind}
              onChange={(e) => patch(i, { kind: e.target.value as Rule['kind'], pattern: '', target: '' })}
            >
              {Object.entries(operations).map(([k, v]) => (
                <option key={k} value={k}>
                  {v}
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            适用应用
            <input
              placeholder="全部应用"
              maxLength={256}
              value={r.appType ?? ''}
              onChange={(e) => patch(i, { appType: e.target.value })}
            />
          </label>
          {r.kind !== 'stripEffort' && (
            <label className="field">
              匹配模式
              <input
                required
                maxLength={256}
                value={r.pattern ?? ''}
                placeholder={
                  r.kind === 'stripSuffix'
                    ? '后缀用英文逗号分隔'
                    : r.kind === 'keepSegments'
                      ? '1 至 256 的段数'
                      : r.kind === 'glob'
                        ? '支持 * 和 ?'
                        : '原模型名或前缀'
                }
                onChange={(e) => patch(i, { pattern: e.target.value })}
              />
            </label>
          )}
          {hasTarget(r.kind) && (
            <label className="field">
              归类为
              <input
                required
                maxLength={256}
                value={r.target ?? ''}
                onChange={(e) => patch(i, { target: e.target.value })}
              />
            </label>
          )}
          <button className="link" type="button" onClick={() => update(rows.filter((_, j) => i !== j))}>
            移除规则
          </button>
        </div>
      ))}
      <button
        className="link"
        type="button"
        disabled={rows.length >= 64}
        onClick={() => update([...rows, { kind: 'stripEffort' }])}
      >
        添加规则
      </button>
    </>
  )
}

export function DisplaySettings({
  prefs,
  close,
}: {
  prefs: ReturnType<typeof useDisplay>
  close: () => void
}) {
  const { actions } = useDashboard()
  const [draft, set] = useState<Display>(prefs.display ?? { view: 'exact' })
  const [remember, save] = useState(prefs.remember)
  const [error, fail] = useState('')
  const candidate = findAction(actions, 'model-rules.compare')?.capability.effect === 'read'
  const current = findAction(actions, 'display.resolve')?.capability
  const modes = current?.input_schema.properties?.view?.enum ?? ['exact']
  const supported = draft.candidate ? candidate : modes.includes(draft.view)
  function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault()
    try {
      prefs.apply(normalize(draft), remember)
      close()
    } catch (err) {
      fail(String(err instanceof Error ? err.message : err))
    }
  }
  function reset() {
    try {
      prefs.apply()
      close()
    } catch (err) {
      fail(String(err))
    }
  }
  return (
    <Modal
      title="展示规则"
      detail="仅对节点、模型和节点与模型分组生效。原始请求、计价模型、费用和趋势保持不变。"
      onClose={close}
    >
      <form onSubmit={submit}>
        <div className="modal-body">
          <label className="field">
            模型归类
            <select
              value={draft.view}
              onChange={(e) => set({ ...draft, view: e.target.value as Display['view'] })}
            >
              {Object.entries(projections).map(([k, v]) => (
                <option key={k} value={k}>
                  {v}
                </option>
              ))}
            </select>
          </label>
          <label className="check-field">
            <input
              type="checkbox"
              disabled={!candidate && !draft.candidate}
              checked={!!draft.candidate}
              onChange={(e) => set({ ...draft, candidate: e.target.checked })}
            />
            用候选模型规则试算，保留当前绑定
          </label>
          {!supported && (
            <Notice>当前实现不支持此选择。请启用候选插件 model-rules 并选择试算，或恢复精确模型名。</Notice>
          )}
          {draft.view === 'custom' && (
            <Rules rows={draft.rules ?? []} update={(rules) => set({ ...draft, rules })} />
          )}
          <small>相同显示名的条目合并，排序值较小的排在前面。隐藏的条目仍计入合计。</small>
          <MapRows name="节点" rows={draft.nodes ?? []} update={(nodes) => set({ ...draft, nodes })} />
          <MapRows name="模型" rows={draft.models ?? []} update={(models) => set({ ...draft, models })} />
          <label className="check-field">
            <input type="checkbox" checked={remember} onChange={(e) => save(e.target.checked)} />
            在此浏览器记住当前节点的展示规则
          </label>
          <small>
            默认离开看板后清除。若记住，使用同一浏览器配置的人可见这些名称和映射。恢复默认会清除已保存的规则。
          </small>
          {error && <Notice>{error}</Notice>}
        </div>
        <footer>
          <button className="btn" type="button" onClick={reset}>
            恢复默认
          </button>
          <button className="btn primary" disabled={!supported}>
            应用规则
          </button>
        </footer>
      </form>
    </Modal>
  )
}
