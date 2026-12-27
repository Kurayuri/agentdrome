import { lazy, Suspense, useState } from 'react'
import { SlidersHorizontal } from 'lucide-react'
import { useDashboard } from '../dashboard'
import { Pending } from '../ui'

const Console = lazy(() => import('./Management').then(({ Console }) => ({ default: Console })))

export function Management() {
  const [open, setOpen] = useState(false)
  const { snapshot: { node } } = useDashboard()
  return (
    <>
      <button className="btn identity-open" aria-label="管理中心" title="管理中心" onClick={() => setOpen(true)}>
        <SlidersHorizontal size={16} /><span>管理中心</span>
      </button>
      {open && <Suspense fallback={<Pending />}><Console key={node.id} close={() => setOpen(false)} /></Suspense>}
    </>
  )
}
