import { useEffect } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useIdentity } from '../../identity/Identity'
import { Badge, Notice, Pending, time } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { HubInvitations, Identity } from './Invitations'
import { NodePairing } from './Node'
import { delegation, pairing, type PairingView } from './model'
import './pairing.css'

function Peers({ view }: { view: PairingView }) {
  const { allowed, preview, node } = useControl()
  return (
    <section aria-label="已配对设备" className="pair-peers">
      <strong>{node.role === 'hub' ? '已配对节点' : '已配对中心'} · {view.peers.length}</strong>
      {view.peers.map(peer => (
        <article className="pair-card" key={peer.id} aria-label={peer.name}>
          <Identity peer={peer} />
          <div className="pair-actions">
            <Badge status={peer.online ? 'online' : 'offline'} />
            {!peer.online && <small>{peer.last_seen ? '最后在线 ' + time(peer.last_seen) : '尚无在线记录'}</small>}
            {allowed('pairing.remove') && (
              <button className="btn small danger" type="button"
                onClick={() => void preview('pairing.remove', { id: peer.id })}>解除配对</button>
            )}
          </div>
        </article>
      ))}
      {!view.peers.length && <small>尚未建立配对。</small>}
    </section>
  )
}

function LocalPairing() {
  const { node, query } = useControl()
  const client = useQueryClient()
  const { verified } = useIdentity()
  const state = useQuery({
    // The common review closes with an invalidation of ['management'].
    // Keep the editor mounted during that readback and update it by revision.
    queryKey: ['management', node.id, 'pairing'],
    queryFn: async ({ signal }) => {
      const [view, grant] = await Promise.all([
        query('pairing.view', {}, signal),
        node.role === 'node' ? query('delegation.view', {}, signal) : undefined,
      ])
      if (!pairing(view, node.id) || (node.role === 'node' && !delegation(grant))) {
        throw new Error('本机身份或配对状态不匹配。')
      }
      return { view, delegation: delegation(grant) ? grant : undefined }
    },
    retry: false, gcTime: 0, staleTime: 0, refetchInterval: 2000,
    refetchOnWindowFocus: true, refetchIntervalInBackground: true,
  })
  const connections = state.data?.view.peers.map(peer => peer.id + '/' + peer.online).sort().join(',')
  useEffect(() => {
    // Approval precedes the mTLS connection. Reflect the later online/offline
    // transition immediately in the switcher, without rescanning the fleet.
    if (connections !== undefined) void client.invalidateQueries({ queryKey: ['snapshot'], exact: true })
  }, [client, connections])
  if (state.error) return <Notice>{managementError(state.error)} 正在重新核对本机状态。</Notice>
  if (!state.data) return <Pending />
  const { view, delegation: grant } = state.data
  const now = Math.floor(state.dataUpdatedAt / 1000)
  return (
    <div className="pair-layout">
      <div className="pair-main">
        {node.role === 'hub' ? <HubInvitations view={view} now={now} /> :
          grant && <NodePairing view={view} delegation={grant} now={now} />}
      </div>
      <div className="pair-side">
        <section className="pair-card" aria-label="本机身份">
          <strong>本机身份 · {node.role === 'hub' ? '中心' : '节点'}</strong>
          <Identity peer={view.identity} />
          <small>{verified ? '确认前请核对设备指纹和委托范围。' : '确认变更前需使用管理员通行密钥再次验证。'}</small>
        </section>
        <Peers view={view} />
        <small>配对状态更新于 {time(now, false)}</small>
      </div>
    </div>
  )
}

export function Pairing() {
  const { node, local, allowed } = useControl()
  if (node.id !== local.id) return <Notice>配对和委托仅限目标设备的本机管理员设置。</Notice>
  if (node.role === 'standalone') return <Notice>单机模式不建立设备配对。请在首次部署时选择中心或节点角色。</Notice>
  if (!allowed('pairing.view') || (node.role === 'node' && !allowed('delegation.view'))) {
    return <Notice>此版本未提供在线配对与委托，请先升级到 0.3 或兼容版本。</Notice>
  }
  return <LocalPairing key={node.id} />
}
