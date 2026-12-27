import { Suspense, useState } from 'react'
import { CheckCircle2 } from 'lucide-react'
import { Modal, Notice, Pending, time } from '../ui'
import { ControlContext } from './control'
import { useController } from './useController'
import { Review, managementError } from './review'
import { Navigation, panels, type Panel } from './Navigation'
import './management.css'

export function Console({ close, initialPanel = 'collection' }: { close: () => void; initialPanel?: string }) {
  const [panel, setPanel] = useState<Panel>(Object.hasOwn(panels, initialPanel) ? initialPanel as Panel : 'collection')
  const { context, discovery, draft, locked, closeReview, status, setStatus } = useController({
    initial: Object.hasOwn(panels, initialPanel) ? undefined :
      { message: '当前版本未提供该管理功能，未发送原表单。', failure: true },
  })
  const { node, local, refresh } = context
  const maintenance = discovery.data?.maintenance === true
  const available = (Object.keys(panels) as Panel[]).filter(key =>
    maintenance ? key === 'services' || key === 'updates' || key === 'history' : key !== 'pairing' || node.id === local.id)
  const active = available.includes(panel) ? panel : available[0]!
  const View = panels[active][1]
  return (
    <ControlContext.Provider value={context}>
      <Modal title="管理中心" detail={node.name + ' · ' + node.id} onClose={close}
        className="management" busy={locked}>
        <div className="management-workspace">
          <Navigation available={available} active={active} locked={locked} loading={discovery.isFetching}
            refresh={refresh} choose={key => {
              setStatus(undefined)
              setPanel(key)
            }} />
          <div className="modal-body management-body" key={active}>
            {maintenance && <p className="helper">业务服务已停止。可核对用户服务、版本恢复和操作记录。</p>}
            {status && (status.failure ? <Notice>{status.message}</Notice> :
              <div role="status" className="management-ok"><CheckCircle2 size={16} />{status.message}</div>)}
            {discovery.error && (!locked || !discovery.data) ? <Notice>{managementError(discovery.error)}</Notice> :
              !discovery.data ? <Pending /> : <Suspense fallback={<Pending />}><View /></Suspense>}
          </div>
        </div>
        <div className="management-foot">
          <span>{node.id === local.id ? '本机管理员' : '中心委托'} · {discovery.data?.host_version || '等待节点'}</span>
          {discovery.data && <span>上次核对 {time(discovery.data.observed_at)}</span>}
        </div>
      </Modal>
      {draft && <Review draft={draft} close={closeReview} />}
    </ControlContext.Provider>
  )
}
