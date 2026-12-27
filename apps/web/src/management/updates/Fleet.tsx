import { useEffect } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Notice, Pending, time } from '../../ui'
import { useControl } from '../control'
import { phases, validFleet, type Peer, type Report } from './model'

function Member({ peer }: { peer: Peer }) {
  const { preview, allowed } = useControl()
  const submit = (rollback: boolean) => preview('updates.wave', { node: peer.node, rollback })
  const ready = peer.online && peer.observed && peer.delegated && allowed('updates.wave')
  return (
    <section className="update-entry" aria-label={peer.name + ' · 升级状态'}>
      <div>
        <strong>{peer.name}</strong>
        <small>{peer.node}</small>
        <span>{!peer.online ? '离线，未核验' : !peer.observed ? '未委托查看或无法核验' :
          peer.version + (peer.healthy ? ' · 运行正常' : ' · 健康待核验')}</span>
        {peer.digest && <small>清单摘要 · {peer.digest}</small>}
        {peer.observed && !peer.delegated && <small>目标未委托版本安装或回退权限。</small>}
        {peer.attempt && <>
          <small>{peer.attempt.rollback ? '回退' : peer.attempt.pilot ? '试点' : '扩批'}
            {' · '}{peer.verified ? '已回读，健康检查通过' : peer.phase ? phases[peer.phase] : '等待回读'}</small>
          <small>目标操作 ID · {peer.attempt.id}</small>
          <small>中心审批 ID · {peer.attempt.approval}</small>
        </>}
      </div>
      <div className="update-buttons">
        {!peer.verified && <button type="button" className="btn primary" disabled={!ready || !peer.allow}
          onClick={() => void submit(false)}>{peer.pilot ? '设为首台试点' : '扩批到此节点'}</button>}
        {peer.rollback && <button type="button" className="btn danger" disabled={!ready}
          onClick={() => void submit(true)}>回退此节点</button>}
      </div>
    </section>
  )
}

export function Fleet({ current }: { current: Report }) {
  const { node, query } = useControl()
  const client = useQueryClient()
  const { data, error, refetch } = useQuery({
    queryKey: ['management', node.id, 'updates.fleet'],
    queryFn: async ({ signal }) => {
      const fleet = await query<unknown>('updates.fleet', {}, signal)
      if (!validFleet(fleet)) throw new Error('无法核对节点版本')
      return fleet
    },
    gcTime: 0, staleTime: 0, retry: false, refetchInterval: 3000,
  })
  // A hub restart can leave the host picker showing the pre-reconnect
  // snapshot. Re-read it as soon as the live peer set changes.
  const links = data && JSON.stringify(data.peers.map(p => [p.node, p.online, p.version]))
  useEffect(() => {
    if (links) void client.invalidateQueries({ queryKey: ['snapshot'], exact: true })
  }, [client, links])
  if (error) return <Notice>无法取得实时回读，已停止扩批。正在重新连接。</Notice>
  if (!data) return <Pending />
  if (data.installation !== current.installation || data.release.sha256 !== current.current.sha256)
    return <Notice>中心版本变化，等待重新核验。</Notice>
  return (
    <section className="update-box" aria-label="分批升级">
      <div className="update-header">
        <strong>分批升级 · {data.release.version}</strong>
        <button className="btn" type="button" onClick={() => void refetch()}>重新回读</button>
      </div>
      <small>实时观测于 {time(data.observed_at)} · 每次核准一台，确认前重新核对全部已升级节点。</small>
      {data.installation ? <small>批次 ID · {data.installation}</small> :
        <Notice>先在中心完成版本切换，再选择首台试点。节点需委托版本查看和安装权限。</Notice>}
      {data.blocked && <Notice>{data.halted ? '本批已回退，停止扩批。' :
        '此前节点尚未通过实时健康检查，停止扩批。请检查连接和权限，或核对原节点后重新预演。'}</Notice>}
      {!data.peers.length && <small>还没有配对节点。</small>}
      {data.peers.map(peer => <Member key={peer.node} peer={peer} />)}
    </section>
  )
}
