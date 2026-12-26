import { PromptGroups } from '../SourceInfo'
import { number, Table } from '../ui'
import { money, type Summary } from './records'

export function PeriodSummary({ data }: { data: Summary }) {
  const models = new Map<string, number>()
  const countLabel = data.prompt_model_groups ? '计量总数' : '请求数'
  for (const item of data.groups) models.set(item.model, (models.get(item.model) ?? 0) + item.requests)
  const rows = [...models.entries()].sort((a, b) => b[1] - a[1]).slice(0, 6)
  return (
    <>
      <div className="counts">
        <div>
          {countLabel}
          <strong>{number(data.requests)}</strong>
        </div>
        <div>
          输入 / 输出 Token
          <strong>
            {data.unknown_token_requests === data.requests
              ? '—'
              : number(data.input) + ' / ' + number(data.output)}
          </strong>
        </div>
        <div>
          缓存读取 / 写入
          <strong>
            {data.unknown_token_requests === data.requests
              ? '—'
              : number(data.cache_read) + ' / ' + number(data.cache_write)}
          </strong>
        </div>
        <div>
          已知费用
          <strong title={data.unknown_requests === data.requests ? undefined : data.cost_usd}>
            {data.unknown_requests === data.requests ? '—' : money(data.cost_usd)}
          </strong>
        </div>
      </div>
      <PromptGroups count={data.prompt_model_groups} />
      {!!data.mapped_accounts?.length && (
        <Table columns={['映射账号', countLabel, '已知费用', '费用未知']}>
          {data.mapped_accounts.map((a) => (
            <tr key={a.alias}>
              <td>{a.alias}</td>
              <td>{number(a.requests)}</td>
              <td>{a.requests === a.unknown_requests ? '—' : money(a.cost_usd)}</td>
              <td>{number(a.unknown_requests)}</td>
            </tr>
          ))}
        </Table>
      )}
      <div className="bars">
        {rows.map(([model, count]) => (
          <div key={model}>
            <span>{model || '未知模型'}</span>
            <progress
              value={count}
              max={data.requests}
              aria-label={model + (data.prompt_model_groups ? ' 计量占比' : ' 请求占比')}
            />
            <b>{number(count)}</b>
          </div>
        ))}
      </div>
      <p className="panel-note">
        按{countLabel}显示前六个模型。
        {!!data.unknown_token_requests && (
          <>有 {number(data.unknown_token_requests)} 次请求未返回计量，Token 合计只含已测量记录。</>
        )}
        {data.unknown_requests === data.requests ? (
          '当前记录均无可用费用数据。'
        ) : (
          <>
            已记录 <span title={data.recorded_usd}>{money(data.recorded_usd)}</span>，估算{' '}
            <span title={data.estimated_usd}>{money(data.estimated_usd)}</span>。
            {data.unknown_requests > 0 && (
              <>
                另有 {number(data.unknown_requests)} {data.prompt_model_groups ? '条计量' : '次请求'}
                费用未知。
              </>
            )}
          </>
        )}
      </p>
    </>
  )
}
