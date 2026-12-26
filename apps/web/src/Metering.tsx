import { Table, translate } from './ui'

export type Attribution = {
  source_ref?: string
  instance?: string
  account_ref?: string
  provider_ref?: string
  provider_revision?: string
  config_revision?: string
  evidence: 'unknown' | 'selected' | 'verified'
  request_id?: string
  request_tier?: string
  response_tier?: string
  response_model?: string
  tokens_known: boolean
  outcome?: string
}

const parts = {
  input: '未缓存输入',
  output: '输出',
  cache_read: '缓存读取',
  cache_write: '缓存写入',
}
type Part = keyof typeof parts

export type Quote = {
  model: string
  catalog: string
  version: string
  tier?: string
  tier_source?: string
  rule?: string
  tier_multiplier: string
  provider_multiplier: string
  multiplier_source?: string
  components?: Record<Part, string>
  rates?: Record<Part, string | null>
  reason?: string
}

export function QuoteBreakdown({ quote }: { quote: Quote }) {
  return (
    <>
      <h2 className="mt-5 mb-2">计价依据</h2>
      <dl className="result">
        <div><dt>价目表</dt><dd>{quote.catalog} · {quote.version}</dd></div>
        {quote.rule && <div><dt>匹配规则</dt><dd>{quote.rule}</dd></div>}
        {quote.tier && <div><dt>计价档位</dt><dd>{quote.tier} · {translate(quote.tier_source ?? 'unknown')}</dd></div>}
        <div><dt>档位 / 供应商倍率</dt><dd>×{quote.tier_multiplier} / ×{quote.provider_multiplier}</dd></div>
        {quote.multiplier_source && <div><dt>倍率依据</dt><dd>{quote.multiplier_source}</dd></div>}
        {quote.reason && <div><dt>未计价原因</dt><dd>{translate(quote.reason)}</dd></div>}
      </dl>
      {quote.components && (
        <>
          <p className="panel-note">单价为每百万 Token 的美元价格。分项金额已计入倍率。</p>
          <Table columns={['项目', '单价', '金额（美元）']}>
            {(Object.keys(parts) as Part[]).map((key) => (
              <tr key={key}>
                <td>{parts[key]}</td>
                <td>{quote.rates?.[key] ?? '—'}</td>
                <td className="mono">{quote.components?.[key]}</td>
              </tr>
            ))}
          </Table>
        </>
      )}
    </>
  )
}
