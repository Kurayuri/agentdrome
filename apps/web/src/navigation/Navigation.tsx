import { useEffect, useMemo, useRef, useState } from 'react'
import { Activity, ChevronDown, LogOut, SlidersHorizontal } from 'lucide-react'
import { roleName } from '../contracts'
import { useDashboard } from '../dashboard'
import { Brand } from '../ui'
import { catalog, type Page } from './catalog'
import { fold, groupTitles, layoutKey, parseLayout, sections, type Layout } from './layout'
import { usePackagePages } from './packages'
import { Icon } from './Icon'
import './navigation.css'

function read(key: string) {
  try { return localStorage.getItem(key) } catch { return null }
}

export function useNavigation() {
  const { snapshot, local, actions, openManagement } = useDashboard()
  const managed = !!openManagement
  const { entries: packages, diagnose } = usePackagePages()
  const key = layoutKey(local.id, snapshot.node.id)
  const menu = useMemo(() => catalog(snapshot, actions, local.id === snapshot.node.id, managed, packages),
    [snapshot, actions, local.id, managed, packages])
  const [raw, change] = useState(() => read(key))
  const layout = useMemo(() => parseLayout(raw), [raw])
  const [temporary, setTemporary] = useState<{ base: Layout; draft: Layout }>()
  const [hash, route] = useState(location.hash)
  useEffect(() => {
    function onHash() { route(location.hash) }
    function onStorage(e: StorageEvent) {
      if (!e.key || e.key === key) change(read(key))
    }
    window.addEventListener('hashchange', onHash)
    window.addEventListener('storage', onStorage)
    return () => {
      window.removeEventListener('hashchange', onHash)
      window.removeEventListener('storage', onStorage)
    }
  }, [key])
  function save(draft: Layout) {
    try {
      const value = JSON.stringify(draft)
      if (JSON.stringify(parseLayout(value)) !== value || read(key) !== raw) return false
      localStorage.setItem(key, value)
      change(value)
      setTemporary(undefined)
      return true
    } catch {
      return false
    }
  }
  // Collapsing a section must work even if browser storage is blocked.
  // Never write a stale layout just to save a fold.
  const display = temporary?.base === layout ? temporary.draft : layout
  function toggleGroup(id: string) {
    const draft = fold(display, id)
    if (!save(draft)) setTemporary({ base: layout, draft })
  }
  const hidden = new Set(layout.hidden)
  const visible = sections(menu, layout)
    .map(group => ({ ...group, pages: group.pages.filter(p => !hidden.has(p.id)) }))
    .filter(group => group.pages.length)
  const requested = hash.slice(1)
  const current = menu.pages.find(p => p.id === requested)
  const missing = !current && (requested.startsWith('pkg/') ? (diagnose ? 'dependencies' as const : true)
    : requested.startsWith('p/') || ['reader', 'projects', 'jobs'].includes(requested))
  return { current: current ?? menu.pages.find(p => p.id === 'overview')!, missing,
    visible: groupTitles(visible), menu, layout,
    collapsed: display.collapsed ?? [], toggleGroup, save }
}

function Link({ page, active, close }: { page: Page; active: boolean; close: () => void }) {
  const source = page.contribution?.plugin
  const link = useRef<HTMLAnchorElement>(null)
  useEffect(() => {
    if (active) link.current?.scrollIntoView?.({ block: 'nearest' })
  }, [active])
  return (
    <a ref={link} href={'#' + page.id} aria-current={active ? 'page' : undefined} onClick={close}
      aria-label={page.label} aria-description={source ? '来自插件 ' + source : undefined}
      title={source ? page.label + ' · ' + source : page.title}>
      <Icon name={page.icon} />
      <span>{page.label}</span>
      {source && !page.contribution?.native && <small aria-hidden>插件</small>}
    </a>
  )
}

export function Navigation({ nav, close, organize, logout }: {
  nav: ReturnType<typeof useNavigation>
  close: () => void
  organize: () => void
  logout: () => void
}) {
  const { snapshot: { node }, local } = useDashboard()
  return (
    <>
      <a href="#overview" onClick={close}><Brand /></a>
      <nav aria-label="主导航">
        {nav.visible.map(({ id, title, pages }) => {
          const collapsed = nav.collapsed.includes(id)
          const active = !nav.missing && pages.some(page => page.id === nav.current.id)
          return (
            <div key={id} className="nav-section" role="group" aria-label={title}>
              <button className="nav-group" aria-expanded={!collapsed} title={title}
                data-active={collapsed && active || undefined}
                onClick={() => nav.toggleGroup(id)}>
                <span>{title}</span><ChevronDown size={13} aria-hidden />
              </button>
              {!collapsed && pages.map(page => <Link key={page.id} page={page}
                active={!nav.missing && page.id === nav.current.id} close={close} />)}
            </div>
          )
        })}
        {!nav.visible.length && <p className="nav-empty">全部入口已隐藏，可在下方恢复。</p>}
      </nav>
      <button className="nav-organize" onClick={organize}>
        <SlidersHorizontal size={16} />整理导航
      </button>
      <div className="rail-foot">
        <a href="#nodes" onClick={close}>
          <span className="rail-status"><Activity size={18} /></span>
          <span className="stack">
            <strong>{node.name}</strong>
            <small>{node.id === local.id ? '本机' : '远程'} · {roleName(node.role)}模式</small>
          </span>
        </a>
        <button type="button" onClick={logout} title="断开连接" aria-label="断开连接">
          <LogOut size={17} />
        </button>
      </div>
    </>
  )
}
