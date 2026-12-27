import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { ApiError, type Api } from '../api'
import { Brand, Notice, Pending } from '../ui'
import { adminProfile, identityError, verify, type AdminProfile } from './protocol'

type Change = { action: 'reauthenticate' } | { action: 'add'; label: string } | { action: 'revoke'; id: string }
interface Identity {
  admin: boolean
  busy: boolean
  verified: boolean
  profile?: AdminProfile
  reauthenticate: () => Promise<AdminProfile>
  add: (label: string) => Promise<AdminProfile>
  revoke: (id: string) => Promise<AdminProfile>
}

const denied = async (): Promise<never> => { throw new ApiError('请先以管理员身份登录。', 'forbidden') }
export const AdminConnection = createContext<(proof: string) => void>(() => {})
const IdentityContext = createContext<Identity>({
  admin: false, verified: false, busy: false, reauthenticate: denied, add: denied, revoke: denied,
})

export function useIdentity() {
  return useContext(IdentityContext)
}

const queryKey = ['identity', 'profile']

// Mounted only with a session proof from a completed ceremony. The host
// rechecks it (including its cookie) before we show any management controls.
export function IdentitySession({ api, exit, children }: {
  api: Api
  exit: (expired: boolean) => void
  children: ReactNode
}) {
  const client = useQueryClient()
  const [busy, setBusy] = useState(false)
  const pending = useRef<AbortController | null>(null)
  const [now, setNow] = useState(() => Date.now() / 1000)
  const session = useQuery({
    queryKey, enabled: !busy, staleTime: 0, refetchOnWindowFocus: true,
    queryFn: async ({ signal }) => {
      const data = await api.identity({ action: 'status' }, signal)
      if (!signal.aborted && data.authenticated === false) exit(true)
      return adminProfile(data)
    },
  })
  const profile = session.data
  useEffect(() => () => pending.current?.abort(), [])
  useEffect(() => {
    if (!profile) return
    const current = Date.now() / 1000
    const next = profile.verified_until > current
      ? Math.min(profile.expires_at, profile.verified_until)
      : profile.expires_at
    if (next <= current) {
      exit(true)
      return
    }
    const timer = window.setTimeout(() => setNow(Date.now() / 1000), (next - current) * 1000 + 20)
    return () => clearTimeout(timer)
  }, [profile, now, exit])

  async function change(command: Change) {
    if (pending.current) throw new ApiError('请等待当前验证完成。', 'busy')
    const controller = new AbortController()
    pending.current = controller
    setBusy(true)
    try {
      await client.cancelQueries({ queryKey })
      const next = command.action === 'revoke'
        ? adminProfile(await api.identity(command, controller.signal))
        : (await verify(api, command, controller.signal)).profile
      controller.signal.throwIfAborted()
      client.setQueryData(queryKey, next)
      setNow(Date.now() / 1000)
      return next
    } catch (failure) {
      throw new Error(identityError(failure))
    } finally {
      pending.current = null
      setBusy(false)
    }
  }

  if (!profile) {
    if (!session.error) return <Pending />
    return (
      <div className="center-message">
        <Brand />
        <Notice>{identityError(session.error)}</Notice>
        <button className="btn primary" onClick={() => void session.refetch()}>重新核对身份</button>
        <button className="btn" onClick={() => exit(false)}>退出登录</button>
      </div>
    )
  }

  return (
    <IdentityContext.Provider value={{
      admin: true, busy, profile, verified: profile.verified_until > now,
      reauthenticate: () => change({ action: 'reauthenticate' }),
      add: label => change({ action: 'add', label }),
      revoke: id => change({ action: 'revoke', id }),
    }}>
      {children}
    </IdentityContext.Provider>
  )
}
