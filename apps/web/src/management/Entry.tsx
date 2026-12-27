import { lazy, Suspense } from 'react'
import { SlidersHorizontal } from 'lucide-react'
import { useDashboard } from '../dashboard'
import { Pending } from '../ui'

const Console = lazy(() => import('./Management').then(({ Console }) => ({ default: Console })))

export function Management() {
  const { openManagement } = useDashboard()
  return (
    <button className="btn identity-open" aria-label="管理中心" title="管理中心"
      onClick={() => openManagement?.()}>
      <SlidersHorizontal size={16} /><span>管理中心</span>
    </button>
  )
}

export function ManagementView({ panel, close }: { panel: string; close: () => void }) {
  const { snapshot: { node } } = useDashboard()
  return <Suspense fallback={<Pending />}><Console key={node.id} initialPanel={panel} close={close} /></Suspense>
}
