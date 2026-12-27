import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Archive, ArchiveRestore, FolderOpen } from 'lucide-react'
import { findAction, record, type Action, type Reply } from './contracts'
import { useDashboard } from './dashboard'
import { Pages, pageSize } from './UsagePages'
import { DataState, Notice, Panel, Table, number, time } from './ui'

interface Files {
  items: { name: string; bytes: number; modified_at: number }[]
  has_more: boolean
}

function FilesTable({ list, recover }: { list: Action; recover?: Action }) {
  const { api, local, launch } = useDashboard()
  const [offset, setOffset] = useState(0)
  const input = { limit: pageSize, offset }
  const query = useQuery({
    queryKey: ['read', local.id, list.plugin, list.capability.id, input],
    queryFn: ({ signal }) => api.read<Files>(local.id, list, input, signal),
    enabled: local.online,
    refetchOnWindowFocus: false,
  })
  const items = Array.isArray(query.data?.items) ? query.data.items : []
  return (
    <>
      <DataState query={{ ...query, supported: true }} empty={items.length ? undefined : '本页没有可用备份'}>
        <Table columns={['备份名', '修改时间', '大小', '操作']}>
          {items.map(({ name, bytes, modified_at }) => (
            <tr key={name}>
              <td>{name}</td>
              <td>{time(modified_at)}</td>
              <td>{number(bytes)} 字节</td>
              <td>
                {recover && (
                  <button
                    type="button"
                    className="link"
                    onClick={() => launch({ action: recover, input: { name }, fixed: true })}
                  >
                    预览合并
                  </button>
                )}
              </td>
            </tr>
          ))}
        </Table>
      </DataState>
      <Pages offset={offset} more={query.data?.has_more} onChange={setOffset} />
    </>
  )
}

export function LedgerBackups() {
  const { actions, local, snapshot, launch, openManagement } = useDashboard()
  const [show, setShow] = useState(false)
  const operation = (id: string, effect: 'write' | 'read' = 'write') => {
    const action = findAction(actions, id)
    return action?.capability.effect === effect && action.capability.visibility === 'local'
      ? action
      : undefined
  }
  const backup = operation('telemetry.backup')
  const recover = operation('telemetry.recover')
  const list = operation('telemetry.backups', 'read')
  if (snapshot.node.id !== local.id || (!backup && !recover && !list)) return null
  return (
    <Panel title="账本备份与恢复" label="账本备份与恢复" extra={<small>{local.name} · 本机</small>}>
      <p className="panel-note">
        包含请求明细、日汇总和不可重建的配额样本。文件存放在账本插件的私有目录，未加密，请妥善保管。
        恢复时只补入缺失记录，已清理的事件不能通过合并恢复。遇到金额、修订或配额冲突会停止整批合并。
      </p>
      <div className="local-row">
        {openManagement && (
          <button className="btn" disabled={!local.online} onClick={() => openManagement('ledger')}>
            <Archive size={16} />
            管理账本与投递
          </button>
        )}
        {!openManagement && backup && (
          <button className="btn" disabled={!local.online} onClick={() => launch({ action: backup })}>
            <Archive size={16} />
            创建备份
          </button>
        )}
        {!openManagement && recover && (
          <button className="btn" disabled={!local.online} onClick={() => launch({ action: recover })}>
            <ArchiveRestore size={16} />
            按名称恢复
          </button>
        )}
        {!openManagement && list && (
          <button
            className="btn"
            aria-expanded={show}
            disabled={!local.online}
            onClick={() => setShow(!show)}
          >
            <FolderOpen size={16} />
            {show ? '收起列表' : '查看本机备份'}
          </button>
        )}
      </div>
      {!openManagement && show && list && <FilesTable list={list} recover={recover} />}
    </Panel>
  )
}

export const archiveOperation = (id: string) => id === 'telemetry.backup' || id === 'telemetry.recover'

export function validArchive(reply: Reply, id: string): boolean {
  const r = reply.result
  if (
    !archiveOperation(id) ||
    !record(r) ||
    r.operation !== id ||
    r.safe !== true ||
    typeof r.name !== 'string' ||
    !/^[A-Za-z0-9_-]{1,64}$/.test(r.name) ||
    !record(r.counts) ||
    typeof r.sha256 !== 'string' ||
    !/^[a-f0-9]{64}$/.test(r.sha256) ||
    typeof r.source_node !== 'string' ||
    !r.source_node ||
    r.verified !== (reply.status === 'ok')
  )
    return false
  const nonnegative = (n: unknown): n is number => typeof n === 'number' && Number.isSafeInteger(n) && n >= 0
  const { details, gateway, days, observations, nodes, retired = 0 } = r.counts
  if (
    !nonnegative(details) ||
    !nonnegative(gateway) ||
    !nonnegative(days) ||
    !nonnegative(observations) ||
    !nonnegative(retired) ||
    !nonnegative(nodes) ||
    !nonnegative(r.records) ||
    nodes > r.records ||
    details + gateway + days + observations + retired !== r.records
  )
    return false
  return (
    id !== 'telemetry.recover' ||
    (r.conflicts === 0 &&
      nonnegative(r.inserted) &&
      nonnegative(r.duplicates) &&
      r.inserted + r.duplicates === r.records)
  )
}

export function ArchiveResult({ reply, id }: { reply: Reply; id: string }) {
  const r = reply.result
  if (!record(r) || !record(r.counts)) return <Notice>未收到有效的备份摘要。</Notice>
  const counts = r.counts
  const count = (item: unknown) => number(typeof item === 'number' ? item : undefined)
  const text = (item: unknown) => (typeof item === 'string' ? item : '—')
  const merged = id === 'telemetry.recover'
  return (
    <>
      {!validArchive(reply, id) && (
        <Notice>
          {r.safe === false
            ? '已有记录与备份冲突。未修改账本，请先核对来源。'
            : '摘要或校验结果不完整，请在本机核对文件和账本。'}
        </Notice>
      )}
      <dl className="result">
        <div>
          <dt>备份文件</dt>
          <dd>{text(r.name)}.jsonl</dd>
        </div>
        <div>
          <dt>生成节点</dt>
          <dd>{text(r.source_node)}</dd>
        </div>
        <div>
          <dt>记录数</dt>
          <dd>
            {count(r.records)} 条 · {count(counts.nodes)} 个节点
          </dd>
        </div>
        <div>
          <dt>内容</dt>
          <dd>
            明细 {count(counts.details)} · 网关 {count(counts.gateway)} · 日汇总 {count(counts.days)} · 配额{' '}
            {count(counts.observations)}
            {typeof counts.retired === 'number' && counts.retired > 0 && (
              <> · 去重标记 {count(counts.retired)}</>
            )}
          </dd>
        </div>
        {merged && (
          <div>
            <dt>合并结果</dt>
            <dd>
              新增 {count(r.inserted)} · 重复 {count(r.duplicates)} · 冲突 {count(r.conflicts)}
            </dd>
          </div>
        )}
        <div>
          <dt>内容 SHA-256</dt>
          <dd>{text(r.sha256)}</dd>
        </div>
        {reply.status === 'ok' && r.verified === true && (
          <div>
            <dt>回读校验</dt>
            <dd>已通过</dd>
          </div>
        )}
      </dl>
    </>
  )
}
