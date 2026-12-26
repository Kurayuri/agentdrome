import { useState } from 'react'
import type { Provider } from '../Accounts'
import { appName, type Fields } from '../contracts'
import { useRead } from '../dashboard'
import { DataState, Notice, number } from '../ui'
import { eligible, pinned, type Pin, type Plan, type Rule } from './policy'

export function CallerFields({ app, initial }: { app: string; initial?: Fields }) {
  const directory = useRead<{ providers: Provider[] }>('provider.list')
  const items = eligible(directory.data?.providers ?? [], app)
  const [chosen, setChosen] = useState<Pin[]>(() =>
    Array.isArray(initial?.providers) ? initial.providers : [],
  )
  const [models, setModels] = useState(() =>
    Array.isArray(initial?.models) ? initial.models.join(', ') : '',
  )
  const stale = chosen.filter((pin) => !items.some((p) => pinned(p, pin)))
  const available = chosen.length > 0 && !stale.length && !directory.error
  const remove = (pin: Pin) => setChosen((current) => current.filter((p) => !pinned(p, pin)))
  const editing = !!initial?.caller
  return (
    <>
      <label className="field">
        调用方 ID
        <input
          name="caller"
          type="text"
          maxLength={96}
          required
          readOnly={editing}
          pattern="[A-Za-z0-9][A-Za-z0-9._\-]*"
          placeholder="例如 build"
          defaultValue={String(initial?.caller ?? '')}
        />
      </label>
      <input type="hidden" name="revision" value={Number(initial?.revision ?? 0)} />
      <DataState query={directory}>
        {stale.length > 0 && (
          <Notice>
            部分供应商已更新或不可用。移除旧版本后，请核对并勾选要授权的版本。
            {stale.map((p) => (
              <div key={p.id}>
                {p.id} · v{p.revision}{' '}
                <button className="link" type="button" onClick={() => remove(p)}>
                  移除旧版本
                </button>
              </div>
            ))}
          </Notice>
        )}
        <fieldset className="check-group min-w-0">
          <legend>允许的本机供应商版本（最多 16 个）</legend>
          {items.map((p) => {
            const selected = chosen.some((pin) => pinned(p, pin))
            return (
              <label key={p.id + ':' + p.revision} className="check-field">
                <input
                  type="checkbox"
                  className="shrink-0"
                  checked={selected}
                  disabled={!selected && (chosen.length >= 16 || stale.some((pin) => pin.id === p.id))}
                  onChange={() =>
                    selected ? remove(p) : setChosen([...chosen, { id: p.id, revision: p.revision }])
                  }
                />
                <span className="stack">
                  <strong>
                    {p.name} · v{p.revision} · {p.model}
                  </strong>
                  <small>{p.id}</small>
                </span>
              </label>
            )
          })}
          {items.length === 0 && <small>请先为 {appName(app)} 添加本机 API 供应商。</small>}
        </fieldset>
      </DataState>
      <input type="hidden" name="providers" value={available ? JSON.stringify(chosen) : ''} />
      <label className="field">
        允许的模型 ID
        <textarea
          rows={2}
          name="models"
          required
          spellCheck={false}
          value={models}
          placeholder="使用逗号或换行分隔"
          onChange={(event) => setModels(event.target.value)}
        />
        <small>区分大小写，最多 32 个。实际可用范围还受代理路由配置限制。</small>
      </label>
      <button
        type="button"
        className="link justify-self-start"
        disabled={!available}
        onClick={() =>
          setModels(
            [...new Set(items.filter((p) => chosen.some((pin) => pinned(p, pin))).map((p) => p.model))].join(
              ', ',
            ),
          )
        }
      >
        填入所选供应商的模型
      </button>
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="field">
          并发上限
          <input
            name="concurrency"
            className="w-full min-w-0"
            type="number"
            min={1}
            max={64}
            required
            defaultValue={Number(initial?.concurrency ?? 1)}
          />
        </label>
        <label className="field">
          UTC 每日尝试次数
          <input
            name="daily_budget"
            className="w-full min-w-0"
            type="number"
            min={1}
            max={1_000_000}
            required
            defaultValue={String(initial?.daily_budget ?? '')}
            placeholder="1 至 1,000,000"
          />
        </label>
      </div>
    </>
  )
}

function Summary({ value }: { value: Rule }) {
  const directory = useRead<{ providers: Provider[] }>('provider.list')
  return (
    <dl className="result">
      <div>
        <dt>调用方 ID</dt>
        <dd>
          {value.caller} · v{value.revision} · {value.enabled ? '已授权' : '已撤销'}
        </dd>
      </div>
      <div>
        <dt>供应商</dt>
        <dd>
          {value.providers.map((pin) => {
            const name = directory.data?.providers.find((p) => pinned(p, pin))?.name
            return (
              <p key={pin.id}>
                {name && name + ' · '}
                {pin.id} · v{pin.revision}
              </p>
            )
          })}
        </dd>
      </div>
      <div>
        <dt>模型 ID</dt>
        <dd>{value.models.join('、')}</dd>
      </div>
      <div>
        <dt>并发上限</dt>
        <dd>{number(value.concurrency)}</dd>
      </div>
      <div>
        <dt>UTC 日预算</dt>
        <dd>{number(value.daily_budget)} 次尝试</dd>
      </div>
    </dl>
  )
}

export function CallerReview({ plan }: { plan: Plan }) {
  return (
    <>
      <strong>
        {appName(plan.app)} · {plan.after.enabled ? '授权调用方' : '撤销调用方授权'}
      </strong>
      {plan.before && (
        <section className="result-card">
          <strong>变更前</strong>
          <Summary value={plan.before} />
        </section>
      )}
      <section className="result-card">
        <strong>变更后</strong>
        <Summary value={plan.after} />
      </section>
    </>
  )
}
