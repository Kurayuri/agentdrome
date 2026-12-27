import { useQuery } from '@tanstack/react-query'
import { Notice, Pending, time } from '../../ui'
import { useControl } from '../control'
import { Fleet } from './Fleet'
import { available, labels, phases, validReport, type Receipt, type Report } from './model'
import './updates.css'

const size = (v: number) => (v / 1048576).toFixed(1) + ' MiB'

function Archive({ row, ready }: { row: Receipt; ready: boolean }) {
  const { preview, allowed } = useControl()
  const archive = row.backup
  return (
    <section className="update-entry" aria-label={labels[row.change.type] + ' · ' + row.id}>
      <div>
        <strong>{labels[row.change.type]} · {phases[row.phase]}</strong>
        <span>{row.from.version} → {row.to.version} · {time(row.at)}</span>
        <small>操作 ID · {row.id}</small>
        <small>清单摘要 · {row.to.sha256}</small>
        {row.change.archive && <small>源备份 ID · {row.change.archive}</small>}
        {row.change.type === 'restore' && (row.phase === 'healthy' || row.phase === 'completed') && <small>已恢复到独立目录 restore-{row.id}，保留原目录。</small>}
        {archive && <small>已核验加密备份 · {archive.files} 个文件 · {size(archive.bytes)} · {archive.sha256}</small>}
      </div>
      {archive && allowed('updates.archive') && <div className="update-buttons">
        {(['verify', 'restore'] as const).map(type => (
          <button key={type} type="button" className="btn" disabled={!ready}
            onClick={() => void preview('updates.archive', { type, archive: archive.id })}>{labels[type]}</button>
        ))}
      </div>}
    </section>
  )
}

function Catalog({ report, ready }: { report: Report; ready: boolean }) {
  const { node, local, allowed, preview } = useControl()
  if (node.id !== local.id || (node.role === 'node' && !report.maintenance) || !allowed('updates.local'))
    return <Notice>请从中心本机的“分批升级”核准节点版本变更。此处可核对目标状态及备份。</Notice>
  const candidates = report.releases.filter(item => item.id !== report.current.id)
  return (
    <section className="update-box" aria-label="签名版本目录">
      <strong>签名版本目录</strong>
      <small>预演时验证完整发行包。切换前暂停业务、加密备份并试启动，失败时自动回退。连接中断后请重新登录查看记录。</small>
      {!candidates.length && <small>没有其他已签名版本。</small>}
      {candidates.map(candidate => {
        const eligible = available(candidate, report.current)
        return (
          <div className="update-entry" key={candidate.id}>
            <div>
              <span>{candidate.version} · {candidate.id} · {eligible ? '兼容' : '版本较旧或格式不兼容'}</span>
              <small>{candidate.platform} · 管理协议 {candidate.manager} · 数据格式 {candidate.data}</small>
              <small>清单摘要 · {candidate.sha256}</small>
            </div>
            <button type="button" className="btn primary" disabled={!ready || !eligible || report.maintenance}
              onClick={() => void preview('updates.local', { type: 'switch', release: candidate.id })}>切换到 {candidate.version}</button>
          </div>
        )
      })}
      {report.previous && <div className="update-buttons">
        <button type="button" className="btn danger" disabled={!ready}
          onClick={() => void preview('updates.local', { type: 'rollback' })}>回退到 {report.previous.version}</button>
      </div>}
    </section>
  )
}

export function Updates() {
  const { local, node, allowed, preview, query } = useControl()
  const enabled = allowed('updates.status')
  const { data, error, refetch } = useQuery({
    queryKey: ['management', node.id, 'updates.status'], enabled,
    queryFn: async ({ signal }) => {
      const value = await query<unknown>('updates.status', {}, signal)
      if (!validReport(value, node.id)) throw new Error('无法核对版本信息')
      return value
    },
    gcTime: 0, staleTime: 0, retry: false, refetchInterval: 5000,
  })
  if (!enabled) return <Notice>目标未提供或未委托版本查看权限。</Notice>
  if (error) return <Notice>无法核验当前版本。请核对连接、独立管理组件和已签名的发行目录。服务切换期间连接会短暂中断。</Notice>
  if (!data) return <Pending />
  const enough = data.free >= data.required
  const ready = data.healthy || data.maintenance
  return (
    <div className="updates">
      <section className="update-box" aria-label="实时版本">
        <div className="update-header">
          <strong>当前版本 {data.current.version} · {data.maintenance ? '维护模式' : data.healthy ? '运行正常' : '健康待核验'}</strong>
          <button className="btn" type="button" onClick={() => void refetch()}>核对版本</button>
        </div>
        <small>{data.maintenance ? '维护' : '业务'} PID {data.pid} · 可用 {size(data.free)} · 备份与隔离副本预计需要 {size(data.required)}</small>
        <small>清单摘要 · {data.current.sha256}</small>
        <small>Ed25519 目录签名公钥指纹 · {data.key_id}</small>
        {!enough && <Notice>可用空间不足，无法进行冷备份或版本切换。</Notice>}
      </section>
      <Catalog report={data} ready={ready && enough} />
      {node.role === 'hub' && node.id === local.id && allowed('updates.fleet') && <Fleet current={data} />}
      <section className="update-box" aria-label="备份与操作记录">
        <div className="update-header">
          <strong>备份与操作记录</strong>
          {allowed('updates.archive') && <button type="button" className="btn" disabled={!ready || !enough}
            onClick={() => void preview('updates.archive', { type: 'backup' })}>创建加密备份</button>}
        </div>
        <small>最多保留 16 条记录，含当前版本的切换凭据。密钥单独保存在目标设备。核验与恢复会暂停业务。核验不解档，隔离恢复按所选备份单独核对空间，保留现有数据，副本需重新授权。</small>
        {data.history.map(row => <Archive key={row.id} row={row} ready={ready} />)}
      </section>
    </div>
  )
}
