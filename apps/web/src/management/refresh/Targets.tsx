import { useState } from 'react'
import { binding, targetName, type QuotaTarget, type TargetRef } from '../../quota'
import { Badge, Notice, Table } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'

interface Directory {
  app: string
  node: string
  generation: number
  targets: QuotaTarget[]
}

export function Evidence({ target }: { target: TargetRef }) {
  return (
    <details>
      <summary className="cursor-pointer">修订 {target.revision.slice(0, 12)}</summary>
      <div className="grid gap-1 text-xs [overflow-wrap:anywhere]">
        <span>目标 {target.id}</span>
        <span>完整修订 {target.revision}</span>
        {target.account_ref && <span>账号 {target.account_ref}</span>}
        {target.provider_ref && <span>供应商 {target.provider_ref}</span>}
        {target.pool_ref && <span>共享额度池 {target.pool_ref}</span>}
        {target.plan && <span>订阅 {target.plan}</span>}
      </div>
    </details>
  )
}

export function Targets({ app, generation, network, record, execute }: {
  app: string
  generation: number
  network: boolean
  record: boolean
  execute: (id: string, input: object) => void
}) {
  const { node, query } = useControl()
  const [items, change] = useState<QuotaTarget[]>()
  const [selection, select] = useState<string[]>([])
  const [busy, waiting] = useState(false)
  const [error, failure] = useState('')
  async function load() {
    if (busy) return
    waiting(true)
    failure('')
    change(undefined)
    select([])
    try {
      const result = await query<Directory>('refresh.targets', { app, generation })
      if (result?.node !== node.id || result.app !== app || result.generation !== generation
        || !Array.isArray(result.targets) || !result.targets.every(t =>
          t.node === node.id && t.app === app && typeof t.id === 'string'
          && typeof t.available === 'boolean' && /^[a-f0-9]{64}$/.test(t.revision)))
        throw new Error('目标目录已变化')
      change(result.targets)
    } catch (e) {
      failure(managementError(e))
    } finally {
      waiting(false)
    }
  }
  function issue(action: string, input: object) {
    // One selection belongs to one review. Even an abandoned or failed review
    // requires a new directory check before issuing a different request.
    change(undefined)
    select([])
    execute(action, input)
  }
  const key = (row: QuotaTarget) => binding(node.id, app, row)
  const chosen = items?.filter(t => selection.includes(key(t))).map(({ id, revision }) => ({ id, revision })) ?? []
  return (
    <section className="grid min-w-0 gap-3 border-t border-slate-200 pt-4" aria-label="指定配额目标">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <strong>指定配额目标</strong>
        <button className="btn" disabled={busy} onClick={() => void load()}>
          {busy ? '正在核对…' : '核对配额目标'}
        </button>
      </div>
      <small>核对目录可能启动本地客户端检查登录状态。只有确认后才会发起配额请求。</small>
      {error && <Notice>{error} 请回读本地记录，再重新选择。</Notice>}
      {items && (items.length === 0 ? <Notice>目标目录为空。</Notice> :
        <>
          <Table columns={['选择', '目标与修订', '类型', '当前状态', '单次查询']}>
            {items.map(row => {
              const id = key(row)
              const selected = selection.includes(id)
              return (
                <tr key={id}>
                  <td><input type="checkbox" aria-label={'选择 ' + targetName(row)}
                    disabled={!record || (!selected && chosen.length >= 16)} checked={selected}
                    onChange={() => select(selected ? selection.filter(k => k !== id) : [...selection, id])} /></td>
                  <td><strong>{targetName(row)}</strong><Evidence target={row} /></td>
                  <td>{row.kind === 'native' ? '原生订阅' : '供应商余额'} · {row.custody === 'hub' ? '中心' : '本机'}</td>
                  <td><Badge status={row.status} /></td>
                  <td><button className="btn" disabled={!network || !row.available}
                    onClick={() => issue('refresh.query', { id: row.id, revision: row.revision })}>仅查询不入账</button></td>
                </tr>
              )
            })}
          </Table>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <small>已选 {chosen.length} / 16 · 不可用的目标只记录状态</small>
            <button className="btn primary" disabled={!record || chosen.length === 0}
              onClick={() => issue('refresh.record', { targets: chosen })}>刷新所选并入账</button>
          </div>
          {!network ? <Notice>需由目标为此应用授予联网查询权限，并启用配额查询组件。</Notice> :
            !record && <small>记录历史还需要配额入账权限与受支持的账本组件。</small>}
        </>)}
    </section>
  )
}
