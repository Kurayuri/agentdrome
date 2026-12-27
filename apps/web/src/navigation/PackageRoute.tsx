import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { record, type Fields } from '../contracts'
import { useDashboard } from '../dashboard'
import { PackageFrame, type PackagePage } from '../custom-views/package/PackageFrame'
import { ControlContext } from '../management/control'
import { useController } from '../management/useController'
import { Review } from '../management/review'
import { Notice, Panel, Pending } from '../ui'
import { PackageForm } from './PackageForm'
import { target, type Entry } from './packages'
import '../management/management.css'

function checkedPage(entry: Entry, data: unknown): PackagePage {
  const { sha256, queries } = entry
  if (!sha256 || !record(data) || typeof data.html !== 'string' ||
      Object.entries(entry).some(([key, value]) => key !== 'queries' && data[key] !== value) ||
      !Array.isArray(data.queries) || data.queries.length !== queries.length ||
      data.queries.some((query, index) => query !== queries[index])) throw new Error('页面目标已变化。')
  return { ...entry, sha256, html: data.html }
}

export default function PackageRoute({ entry }: { entry: Entry }) {
  const { snapshot, openManagement } = useDashboard()
  const { context, draft, locked, status, closeReview } = useController({ observeOnly: true })
  const { query, preview, refresh, node } = context
  const [form, showForm] = useState(!entry.sha256)
  const owner = snapshot.plugins.find(plugin => plugin.manifest.id === entry.plugin)
  const capability = owner?.manifest.capabilities.find(cap => cap.id === entry.capability)
  const active = !!openManagement && node.id === entry.node && !!capability
  const page = useQuery({
    queryKey: ['package-template', entry],
    enabled: active && !form,
    queryFn: async ({ signal }) => checkedPage(entry, await query('plugins.page', target(entry), signal)),
    retry: false, gcTime: 0, staleTime: Infinity, refetchInterval: false,
  })
  if (!active || !capability || !owner?.package_id) return <Notice>该入口在当前节点不可用。</Notice>

  const primaryRead = entry.effect === 'read'
  const canChoose = entry.sha256 && (!primaryRead || entry.queries.includes(entry.capability))
  async function read(id: string, input: Fields, signal: AbortSignal) {
    if (locked || (form ? !primaryRead || id !== entry.capability : !entry.queries.includes(id)))
      throw new Error('超出页面授权范围。')
    try {
      return await query('plugins.page_read', { ...target(entry), query: id, input }, signal)
    } catch (failure) {
      if (!signal.aborted) refresh()
      throw failure
    }
  }
  const review = primaryRead ? undefined : (input: Fields) => {
    if (!locked) void preview('plugins.page_write', { ...target(entry), input })
  }
  return (
    <ControlContext.Provider value={context}>
      <Panel className="min-w-0 [overflow-wrap:anywhere]" title={'插件 · ' + entry.plugin} label="目录包入口"
        extra={canChoose && <button className="btn" disabled={locked}
          onClick={() => showForm(!form)}>{form ? '打开隔离页面' : '使用宿主表单'}</button>}>
        <div className="grid gap-4 p-5">
          <small>{[node.name, entry.app, entry.instance, entry.capability].filter(Boolean).join(' · ')}</small>
          {status && (status.failure ? <Notice>{status.message}</Notice> : <div role="status">{status.message}</div>)}
          {form ? <PackageForm entry={entry} capability={capability} locked={locked} query={read} preview={review} /> :
            page.error ? <Notice>页面已失效或目标不符，请重新核对插件状态。</Notice> :
              page.data ? <PackageFrame page={page.data} query={read} preview={review} /> : <Pending />}
        </div>
      </Panel>
      {draft && <Review draft={draft} close={closeReview} pageTarget={{ entry, packageId: owner.package_id }} />}
    </ControlContext.Provider>
  )
}
