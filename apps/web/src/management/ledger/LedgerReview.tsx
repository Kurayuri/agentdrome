import { appName } from '../../applications'
import { ArchiveResult } from '../../LedgerBackups'
import { laneName } from '../../Delivery'
import { Summary } from '../../ledger/MaintenanceDialog'
import { managedImpact } from '../../ledger/maintenance'
import type { Fields, Reply } from '../../contracts'
import { Notice, time } from '../../ui'

export function LedgerReview({ id, review }: { id: string; review: Fields }) {
  const applied = review.verified === true || review.status === 'ok'
  if (id === 'ledger.retry') {
    if (applied) return <p role="status">{review.superseded
      ? '已移除被更高修订取代的隔离项，未追加投递。' : '原始记录已在目标入账，请核对剩余隔离项和待传批次。'}</p>
    return (
      <div className="grid gap-2">
        <Notice>{String(review.impact)}</Notice>
        <span>{appName(String(review.app))} · 隔离项 #{String(review.id)} · {laneName(String(review.lane))}</span>
        <span>隔离时间 {time(Number(review.at))} · 原批次位置 {String(review.position)}</span>
        <small className="[overflow-wrap:anywhere]">原始记录摘要 {String(review.digest)}</small>
      </div>
    )
  }
  if (id === 'ledger.backup' || id === 'ledger.recover') {
    const reply: Reply = applied ? { status: 'ok', result: review } :
      { status: 'preview', result: review, operation_id: '' }
    return (
      <div className="grid min-w-0 gap-2 [overflow-wrap:anywhere]">
        {!applied && <p>{String(review.impact)}</p>}
        <ArchiveResult reply={reply} id={id === 'ledger.backup' ? 'telemetry.backup' : 'telemetry.recover'} />
        {typeof review.merged_sha256 === 'string' && review.safe === true &&
          <small>合并内容摘要 {review.merged_sha256}</small>}
      </div>
    )
  }
  if (!managedImpact(review, id))
    return <Notice>账本回执不完整，请回读目标状态。</Notice>
  return <Summary impact={review} managed />
}
