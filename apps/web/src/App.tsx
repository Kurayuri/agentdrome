import { Component, lazy, Suspense, useEffect, useState, type FormEvent, type ReactNode } from 'react'
import { QueryClient, QueryClientProvider, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  ArrowRight,
  Check,
  ChevronDown,
  KeyRound,
  Menu,
  Monitor,
  RefreshCw,
  Search,
  Server,
} from 'lucide-react'
import {
  apiClient,
  deviceKey,
  forgetToken,
  rememberedToken,
  rememberToken,
  saveToken,
  storedToken,
  takeToken,
  type Api,
} from './api'
import { consoleDiscovery } from './native/actions'
import { actionKey, scope, type Action, type Host, type Request } from './contracts'
import { Workspace, useDashboard } from './dashboard'
import { Navigation, useNavigation } from './navigation/Navigation'
import { Route } from './navigation/Route'
import { Editor as NavigationEditor } from './navigation/Editor'
import { CollectionGuide } from './LocalSettings'
import { BrowserLogin, revokeRemembered } from './local'
import { NotificationListener } from './Notifications'
import { Badge, Brand, Empty, Modal, Notice, Pending, time, translate } from './ui'

const ActionDialog = lazy(() => import('./ActionDialog').then(({ ActionDialog }) => ({ default: ActionDialog })))

function Login({ connect, expired }: { connect: (token: string) => void; expired: boolean }) {
  function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault()
    const token = String(new FormData(e.currentTarget).get('token') ?? '').trim()
    if (token) connect(token)
  }
  return (
    <main className="login">
      <form className="login-form" method="post" onSubmit={submit}>
        <Brand />
        <h1>连接控制台</h1>
        <p className="muted">
          用本机的临时链接登录，或粘贴访问令牌。要在重启后自动登录，可在本机设置中记住此浏览器。
        </p>
        {expired && <Notice>令牌无效或已过期，请重新连接。</Notice>}
        <label className="field">
          <span>访问令牌</span>
          <input
            name="token"
            type="password"
            required
            autoComplete="off"
            autoFocus
            placeholder="粘贴本机访问令牌"
          />
        </label>
        <button className="btn primary w-full" type="submit">
          <KeyRound size={16} />
          连接 Agentdrome
        </button>
      </form>
    </main>
  )
}

function Commands({ onClose }: { onClose: () => void }) {
  const {
    actions,
    launch,
    snapshot: { node },
  } = useDashboard()
  const [term, setTerm] = useState('')
  const [index, setIndex] = useState(0)
  const hits = actions.filter((a) =>
    [a.capability.id, a.capability.title, scope(a), a.plugin]
      .join(' ')
      .toLowerCase()
      .includes(term.trim().toLowerCase()),
  )
  function open(action: Action) {
    onClose()
    launch({ action })
  }
  return (
    <Modal title="快速操作" detail={'目标节点 · ' + node.name} onClose={onClose}>
      <div className="modal-body">
        <label className="filter expanded">
          <Search size={17} />
          <input
            type="search"
            autoFocus
            aria-label="搜索可用能力"
            placeholder="按应用、操作或能力 ID 搜索"
            value={term}
            onChange={(event) => {
              setTerm(event.target.value)
              setIndex(0)
            }}
            onKeyDown={(event) => {
              if (!hits.length) return
              if (event.key === 'Enter') {
                event.preventDefault()
                open(hits[index] ?? hits[0])
                return
              }
              if (!['ArrowDown', 'ArrowUp'].includes(event.key)) return
              event.preventDefault()
              const next = (index + (event.key === 'ArrowDown' ? 1 : -1) + hits.length) % hits.length
              setIndex(next)
              document.getElementById('choice-' + next)?.scrollIntoView({ block: 'nearest' })
            }}
          />
        </label>
        <div className="choices">
          {hits.map((action, i) => (
            <button
              id={'choice-' + i}
              className={i === index ? 'selected' : ''}
              key={actionKey(action)}
              onClick={() => open(action)}
            >
              <span className="stack">
                <strong>{[scope(action), action.capability.title].filter(Boolean).join(' · ')}</strong>
                <small>{action.capability.id}</small>
              </span>
              <span className="ml-auto muted">{translate(action.capability.effect)}</span>
              <ArrowRight size={14} />
            </button>
          ))}
          {!hits.length && <Empty title="未找到可用能力" />}
        </div>
      </div>
    </Modal>
  )
}

function SwitchNode({ onClose }: { onClose: () => void }) {
  const {
    snapshot: { node },
    nodes,
    local,
    switchTo,
  } = useDashboard()
  return (
    <Modal title="切换节点" onClose={onClose}>
      <div className="modal-body">
        <div className="choices">
          {nodes.map((host) => {
            const Icon = host.id === local.id ? Monitor : Server
            return (
              <button
                key={host.id}
                disabled={!host.online || (host.id !== local.id && local.role !== 'hub')}
                onClick={() => {
                  onClose()
                  switchTo(host)
                }}
              >
                <Icon size={18} />
                <span className="stack">
                  <strong>
                    {host.name}
                    {host.id === local.id ? ' · 本机' : ''}
                  </strong>
                  <small>{host.id}</small>
                </span>
                <span className="ml-auto">
                  <Badge status={host.online ? 'online' : 'offline'} />
                </span>
                {node.id === host.id && <Check size={16} />}
              </button>
            )
          })}
        </div>
      </div>
    </Modal>
  )
}

type Overlay = 'organize' | 'menu' | 'commands' | 'switch' | null

// A faulty third-party result must leave navigation and plugin controls usable.
class PageBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  state = { failed: false }
  static getDerivedStateFromError() {
    return { failed: true }
  }
  render() {
    if (!this.state.failed) return this.props.children
    return (
      <Notice>
        当前页面的数据无法显示，请检查能力版本和插件绑定。
        <button className="link ml-2" onClick={() => this.setState({ failed: false })}>
          重新显示
        </button>
      </Notice>
    )
  }
}

function Shell({ logout, updated }: { logout: () => void; updated: number }) {
  const {
    snapshot: { node },
  } = useDashboard()
  const client = useQueryClient()
  const [refreshing, setRefreshing] = useState(false)
  const nav = useNavigation()
  const { current, missing } = nav
  const title = missing ? '入口不可用' : current.title
  const [overlay, setOverlay] = useState<Overlay>(null)
  useEffect(() => {
    function change() {
      setOverlay(null)
    }
    function shortcut(event: KeyboardEvent) {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault()
        if (!document.querySelector('[role=dialog]')) setOverlay('commands')
      }
    }
    window.addEventListener('hashchange', change)
    window.addEventListener('keydown', shortcut)
    return () => {
      window.removeEventListener('hashchange', change)
      window.removeEventListener('keydown', shortcut)
    }
  }, [])
  useEffect(() => {
    document.title = title + ' · Agentdrome'
  }, [title])
  function close() {
    setOverlay(null)
  }
  const navigation = <Navigation nav={nav} close={close} organize={() => setOverlay('organize')} logout={logout} />
  return (
    <div className="shell">
      <aside className="rail">{navigation}</aside>
      <div className="workspace">
        <header className="topbar">
          <button className="menu-btn icon-btn" aria-label="打开导航" onClick={() => setOverlay('menu')}>
            <Menu size={19} />
          </button>
          <button
            className="node-button"
            onClick={() => setOverlay('switch')}
            aria-label={'切换节点，当前 ' + node.name}
          >
            <Monitor size={17} />
            <strong>{node.name}</strong>
            <ChevronDown size={14} />
          </button>
          <Badge status={node.online ? 'online' : 'offline'} />
          <button className="command" aria-label="快速操作" onClick={() => setOverlay('commands')}>
            <Search size={16} />
            <span>快速操作</span>
            <kbd>Ctrl K</kbd>
          </button>
        </header>
        <main className="content">
          <div className="page-title">
            <h1>{title}</h1>
            <div className="flex items-center gap-3">
              <small>更新于 {time(updated / 1000, false)}</small>
              <button
                className="btn"
                disabled={refreshing}
                onClick={async () => {
                  setRefreshing(true)
                  try {
                    await client.invalidateQueries()
                  } finally {
                    setRefreshing(false)
                  }
                }}
              >
                <RefreshCw size={15} className={refreshing ? 'spin' : ''} />
                刷新
              </button>
            </div>
          </div>
          <PageBoundary key={missing ? 'missing' : current.id}>
            {!missing && current.id === 'overview' && <CollectionGuide />}
            <Suspense fallback={<Pending />}>
              <Route page={current} missing={missing} />
            </Suspense>
          </PageBoundary>
        </main>
      </div>
      {overlay === 'organize' && (
        <NavigationEditor catalog={nav.menu} initial={nav.layout} close={close} save={nav.save} />
      )}
      {overlay === 'commands' && <Commands onClose={close} />}
      {overlay === 'switch' && <SwitchNode onClose={close} />}
      {overlay === 'menu' && (
        <Modal title="主导航" onClose={close} className="drawer">
          <div className="rail">{navigation}</div>
        </Modal>
      )}
    </div>
  )
}

function Console({ api, logout }: { api: Api; logout: () => void }) {
  const [target, setTarget] = useState('')
  const [request, setRequest] = useState<Request | null>(null)
  const local = useQuery({
    queryKey: ['snapshot'],
    queryFn: ({ signal }) => api.snapshot(undefined, signal),
  })
  const remote = useQuery({
    queryKey: ['snapshot', target],
    queryFn: ({ signal }) => api.snapshot(target, signal),
    enabled: Boolean(target && local.data),
  })
  const current = target ? remote : local
  const snapshot = current.data
  const error =
    local.error ??
    current.error ??
    (target && snapshot && snapshot.node.id !== target ? new Error('目标节点身份已改变，请返回本机。') : null)
  const home = local.data?.node
  const hosts = local.data?.nodes ?? []
  function switchTo(host: Host) {
    if (!home) return
    const peer = hosts.find((node) => node.id === host.id)
    if (host.id !== home.id && (home.role !== 'hub' || !peer?.online || peer.role !== 'node')) return
    setRequest(null)
    setTarget(host.id === home.id ? '' : host.id)
  }
  if (
    error ||
    (snapshot && (!snapshot.node.online || (target && !hosts.some((n) => n.id === target && n.online))))
  ) {
    return (
      <div className="center-message">
        <Brand />
        <Notice>{error?.message || '目标节点已离线，操作不会排队执行。'}</Notice>
        <div className="flex flex-wrap gap-2">
          <button
            className="btn primary"
            onClick={() => {
              void local.refetch()
              if (target) void remote.refetch()
            }}
          >
            重新连接
          </button>
          {target && (
            <button
              className="btn"
              onClick={() => {
                setRequest(null)
                setTarget('')
              }}
            >
              返回本机
            </button>
          )}
          <button className="btn" onClick={logout}>
            断开连接
          </button>
        </div>
      </div>
    )
  }
  if (!home || !snapshot) return <Pending />
  const nodes = [home, ...hosts.filter((h) => h.id !== home.id)]
  return (
    <Workspace.Provider
      value={{
        api,
        local: home,
        nodes,
        snapshot,
        snapshotUpdatedAt: current.dataUpdatedAt,
        ...consoleDiscovery(snapshot, home.id === snapshot.node.id),
        launch: setRequest,
        switchTo,
      }}
    >
      <Shell key={JSON.stringify([home.id, snapshot.node.id])} logout={logout} updated={current.dataUpdatedAt} />
      {request && (
        <Suspense fallback={<Pending />}>
          <ActionDialog request={request} onClose={() => setRequest(null)} />
        </Suspense>
      )}
    </Workspace.Provider>
  )
}

function Session({ token, exit }: { token: string; exit: (expired: boolean) => void }) {
  const [client] = useState(
    () =>
      new QueryClient({
        defaultOptions: {
          queries: {
            retry: false,
            staleTime: 10_000,
            refetchInterval: 30_000,
            refetchOnWindowFocus: false,
          },
        },
      }),
  )
  const [api] = useState(() => apiClient(token, () => exit(true)))
  return (
    <QueryClientProvider client={client}>
      <NotificationListener api={api} />
      <Console api={api} logout={() => exit(false)} />
    </QueryClientProvider>
  )
}

export function App() {
  const [session, setSession] = useState(() => ({ token: takeToken(), id: 0 }))
  const { token } = session
  const [expired, setExpired] = useState(false)
  function connect(value: string) {
    saveToken(value)
    setSession((old) => ({ token: value, id: old.id + 1 }))
    setExpired(false)
  }
  useEffect(() => {
    function refreshToken() {
      if (!new URLSearchParams(location.hash.slice(1)).has('token')) return
      const next = takeToken()
      setSession((old) => ({ token: next, id: old.id + 1 }))
      setExpired(false)
    }
    function deviceChanged(event: StorageEvent) {
      if (event.key === deviceKey && event.oldValue === token && event.newValue !== token) {
        setSession((old) => ({ token: '', id: old.id + 1 }))
      }
    }
    window.addEventListener('hashchange', refreshToken)
    window.addEventListener('storage', deviceChanged)
    return () => {
      window.removeEventListener('hashchange', refreshToken)
      window.removeEventListener('storage', deviceChanged)
    }
  }, [token])
  if (!token) return <Login connect={connect} expired={expired} />
  function changeLogin(proof: string) {
    if (storedToken() !== token) throw new Error('当前登录已变化。')
    if (proof) rememberToken(proof)
    else {
      forgetToken(token)
      saveToken('')
    }
    setSession((old) => ({ token: proof, id: old.id + 1 }))
    setExpired(false)
  }
  return (
    <BrowserLogin.Provider value={changeLogin}>
      <Session
        key={session.id}
        token={token}
        exit={(failed) => {
          if (storedToken() !== token) return
          const proof = rememberedToken()
          // A tab may still contain a temporary credential from a previous
          // host process. Restore the browser grant only after the 401.
          if (failed && proof && proof !== token) {
            saveToken('')
            const restored = storedToken() === proof ? proof : ''
            setSession((old) => ({ token: restored, id: old.id + 1 }))
            setExpired(!restored)
            return
          }
          changeLogin('')
          if (!failed && proof) {
            forgetToken(proof)
            // Always disconnect locally, including when the service is offline.
            void revokeRemembered(proof).catch(() => {})
          }
          setExpired(failed)
        }}
      />
    </BrowserLogin.Provider>
  )
}
