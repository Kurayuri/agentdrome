import { promptModel, sourceName } from '../applications'
import { appName } from '../contracts'
import { QuoteBreakdown } from '../Metering'
import { Modal, number, translate } from '../ui'
import { type Detail, ledgerTime } from './records'
import { instanceLabel } from './usage'

export function Measurement({
  row,
  close,
  formatTime = ledgerTime,
}: {
  row: Detail
  close: () => void
  formatTime?: (at: number) => string
}) {
  const meta = row.metadata_v2
  const quote = row.quote_v2
  const measured = meta?.tokens_known !== false
  const fields = [
    ['记录 ID', row.id],
    ['节点 ID', row.node],
    ['数据来源', sourceName(row.source)],
    ['来源 ID', row.source],
    ['计数单位', promptModel(row) ? '提示词 × 模型（每轮可能包含多次调用）' : undefined],
    ['事件修订', row.revision?.toString()],
    ['来源引用', meta?.source_ref],
    ['客户端实例', instanceLabel(meta?.instance)],
    ['账号引用', meta?.account_ref ?? '未知'],
    ['报表分组', row.account_alias],
    ['身份依据', translate(meta?.evidence ?? 'unknown')],
    ['供应商 ID', meta?.provider_ref ?? row.provider],
    ['供应商修订', meta?.provider_revision],
    ['配置修订', meta?.config_revision],
    ['关联标识', meta?.request_id],
    ['请求结果', meta?.outcome && translate(meta.outcome)],
    ['模型', row.model],
    ['请求模型', row.request_model],
    ['响应模型', meta?.response_model],
    ['推理强度', row.effort],
    ['请求档位', meta?.request_tier],
    ['响应档位', meta?.response_tier],
    ['计价模型', quote?.model ?? row.pricing_model ?? (row.cost_kind === 'estimate' ? row.model : undefined)],
    ['服务档位', row.tier ?? '未知'],
    ['档位来源', row.tier_source && translate(row.tier_source)],
    ['未缓存输入 / 输出', measured ? number(row.input) + ' / ' + number(row.output) : '未返回计量'],
    ['缓存读取 / 写入', measured ? number(row.cache_read) + ' / ' + number(row.cache_write) : '未知'],
    ['费用（美元）', row.cost_usd ?? '未知'],
    ['计价方式', translate(row.cost_kind)],
    ['汇总截止时间（不含）', row.end != null ? formatTime(row.end) : undefined],
  ]
  return (
    <Modal title="计量明细" detail={appName(row.app) + ' · ' + formatTime(row.at)} onClose={close}>
      <div className="modal-body">
        <dl className="result">
          {fields.map(([label, value]) =>
            value == null ? null : (
              <div key={label}>
                <dt>{label}</dt>
                <dd>{value}</dd>
              </div>
            ),
          )}
        </dl>
        {quote && <QuoteBreakdown quote={quote} />}
      </div>
    </Modal>
  )
}
