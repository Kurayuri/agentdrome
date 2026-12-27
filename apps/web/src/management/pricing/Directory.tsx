import { useState } from 'react'
import { Notice, Pending } from '../../ui'
import { Gate } from '../catalog/shared'
import { useControl } from '../control'
import { managementError } from '../review'
import { columns, optional, programs, sources, useReport, type Catalog, type Inventory, type Program } from './model'
import { RateTable } from './Rates'
import { Rules } from './Rules'

function Switch({ target, catalog }: { target: Program; catalog: Catalog }) {
  const { preview, allowed } = useControl()
  const [source, set] = useState('inline')
  const [file, select] = useState<File>()
  const [error, alert] = useState('')
  const [message, show] = useState('')
  async function update() {
    alert('')
    show('')
    let document: string | undefined
    if (source === 'inline') {
      if (!file?.size || file.size > 2 * 1024 * 1024) return alert('请选择 2 MiB 以内的 LiteLLM JSON 文件。')
      try {
        document = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer())
        JSON.parse(document)
      } catch {
        return alert('无法读取 UTF-8 JSON 文件。')
      }
    }
    await preview('pricing.update', { target, source, document }, value =>
      show('目录已切换 · 新增 ' + value.added + ' · 移除 ' + value.removed + ' · 改价 ' + value.changed))
  }
  return <section className="grid gap-2" aria-label="版本管理">
    <h3>版本管理</h3>
    {allowed('pricing.refresh') && <>
      <p>仅确认后由目标联网，访问 GitHub 上的 LiteLLM 公共价目。下载并校验后保留为候选，需要再次确认才会启用。</p>
      <div><button className="btn" onClick={() => void preview('pricing.refresh', { target },
        () => show('候选目录已下载，当前版本保持不变。'))}>预演联网刷新</button></div>
    </>}
    {allowed('pricing.update') && <>
      <div className="flex flex-wrap items-end gap-2">
        <label className="field">切换来源
          <select value={source} onChange={e => { set(e.target.value); select(undefined); alert('') }}>
            <option value="inline">导入离线目录</option>
            <option value="staged" disabled={!catalog.staged?.version}>启用联网候选</option>
            <option value="previous" disabled={!catalog.previous?.version}>回退上次目录</option>
            <option value="seed">恢复内置目录</option>
          </select>
        </label>
        {source === 'inline' && <label className="field">离线价目文件<input type="file" accept=".json,application/json"
          onChange={e => select(e.target.files?.[0])} /></label>}
        <button className="btn primary" disabled={source === 'inline' && !file} onClick={() => void update()}>预演切换目录</button>
      </div>
      <small>切换将替换整份目录。手工覆盖、计价规则和历史金额保留。离线价目使用 LiteLLM 每个 Token 的美元单价，仅选择可以交付目标的公开 JSON 价目，文件限 2 MiB。</small>
    </>}
    {error && <Notice>{error}</Notice>}
    {message && <p role="status">{message}</p>}
  </section>
}

function Prices({ report }: { report: Catalog }) {
  const { support, prices } = report
  return <>
    <p>来源 {report.source} · {report.models} 个模型 · 版本 {report.version}</p>
    {report.warning && <Notice>目录校验未通过，当前显示可用的回退版本。</Notice>}
    {report.staged && <small>联网候选 · {report.staged.version || '校验失败'}</small>}
    {report.previous && <small>上次目录 · {report.previous.version || '校验失败'}</small>}
    {support && <p>请求 {support.requested} → 计价模型 {support.model} · {support.rule} · {support.manual_override ?
      '手工覆盖' : support.catalog_match ? '命中目录' : '缺少基础价，指定档位请另行试算'}</p>}
    {prices?.prices && <div className="overflow-auto">
      <small>{prices.provider} · 每百万 Token 美元单价 · 正阈值仅在上下文超过该值时生效</small>
      <table aria-label="目录模型价格">
        <thead><tr><th>档位</th><th>上下文阈值</th>{columns.map(([id, title]) => <th key={id}>{title}</th>)}</tr></thead>
        <tbody>{Object.entries(prices.prices).flatMap(([tier, schedule]) => Object.entries(schedule).map(([n, rates]) =>
          <tr key={tier + '/' + n}><td>{tier}</td><td>{n}</td>{columns.map(([id], i) => <td key={id}>{rates[i] ?? '未知'}</td>)}</tr>))}</tbody>
      </table>
    </div>}
  </>
}

function Details({ target }: { target: Program }) {
  const { preview, allowed } = useControl()
  const [source, setSource] = useState('active')
  const [model, search] = useState('')
  const { data, error } = useReport<Catalog>('pricing.catalog', { target, source, model: optional(model) })
  return <>
    {target.sha256 && <small>已核准外部实现 · SHA-256 {target.sha256}</small>}
    <form className="flex flex-wrap gap-2 items-end" onSubmit={e => {
      e.preventDefault()
      search(String(new FormData(e.currentTarget).get('model')))
    }}>
      <label className="field">查看版本
        <select value={source} onChange={e => setSource(e.target.value)}>
          {Object.entries(sources).map(([id, title]) => <option key={id} value={id}>{title}</option>)}
        </select>
      </label>
      <label className="field">查询目录模型<input name="model" maxLength={256} placeholder="可选，精确名称" /></label>
      <button className="btn" type="submit">核对目录</button>
    </form>
    {error ? <Notice>{managementError(error)} 请检查所选版本是否存在。</Notice> : !data ? <Pending /> : <>
      <Prices report={data} />
      <Rules target={target} settings={data.settings} />
      <h3>此实现的手工覆盖</h3>
      <RateTable rates={data.rates} target={target} />
      {['pricing.copy', 'pricing.configure', 'pricing.update', 'pricing.refresh'].some(allowed) && <Gate>
        {allowed('pricing.copy') && <div><button className="btn" onClick={() => void preview('pricing.copy', { target })}>预演合并生效手工表</button></div>}
        {(allowed('pricing.refresh') || allowed('pricing.update')) && <Switch target={target} catalog={data} />}
      </Gate>}
    </>}
  </>
}

export function Directory({ directories }: Inventory) {
  const [id, choose] = useState(directories[0]?.id)
  const target = directories.find(p => p.id === id)
  if (!directories.length) return <Notice>请先在「插件与套件」中启用兼容的计价目录。</Notice>
  return <>
    <h2>目录与规则</h2>
    <label className="field">目录实现
      <select value={id} onChange={e => choose(e.target.value)}>
        {directories.map(p => <option key={p.id} value={p.id}>{programs[p.id]} · {p.id}</option>)}
      </select>
    </label>
    <p>此处可检查候选实现，选择目录不会改变生效绑定。更改会影响使用该实现的所有应用。</p>
    {target && <Details key={target.id} target={target} />}
  </>
}
