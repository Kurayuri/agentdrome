// @vitest-environment jsdom
import { webcrypto } from 'node:crypto'
import { act, cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { discover, type Action, type Fields, type Host, type Snapshot } from '../src/contracts'
import { Workspace, type Dashboard } from '../src/dashboard'
import { NotificationListener, NotificationSettings } from '../src/Notifications'
import { grantConditions, jobConditions, peerConditions, quotaConditions } from '../src/notificationEvents'
import { deliver, save } from '../src/notificationStore'
import type { Sample } from '../src/quota'

const sent = vi.fn()
class Desktop {
  static permission: NotificationPermission = 'default'
  static requestPermission = vi.fn(async () => {
    Desktop.permission = 'granted'
    return 'granted'
  })
  constructor(title: string, settings: NotificationOptions) {
    sent(title, settings)
  }
}

beforeEach(() => {
  localStorage.clear()
  vi.stubGlobal('isSecureContext', true)
  vi.stubGlobal('crypto', webcrypto)
  vi.stubGlobal('Notification', Desktop)
  Desktop.permission = 'default'
  Desktop.requestPermission.mockReset()
  sent.mockReset()
})
afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

const now = Math.floor(Date.now() / 1000)
const self: Host = { id: 'local', online: true, role: 'hub', last_seen: now, name: 'private-marker' }
const peer: Host = {
  id: 'private-marker-node',
  online: false,
  role: 'node',
  last_seen: now,
  name: 'private-marker',
}
const sample: Sample = {
  app: 'codex',
  node: 'local',
  status: 'ok',
  at: now,
  last_success_at: now,
  provider: 'private-marker',
  target_v2: { id: 'private-marker-id', revision: 'a', pool_ref: 'private-marker-pool' },
  metrics: [{ label: 'private-marker-usage', percent: 85 }],
}
const grant = {
  account_id: 'private-marker-account',
  nodes: [{ id: peer.id, status: 'expired', expires_at: now - 1 }],
}
const failed = {
  operation: 'private-marker-operation',
  error: 'private-marker-path',
  app: 'agy',
  lane: 'usage',
  status: 'partial',
  last_success: now - 60,
  failures: 1,
}

function setup({ role = 'hub', remote = false, quota = 'read', topology = 'read', settings = true } = {}) {
  const node = { ...self, role }
  const snapshot = {
    node,
    nodes: [peer],
    bindings: [],
    plugins: [
      {
        status: 'ready',
        enabled: true,
        manifest: {
          id: 'mock',
          apps: [],
          instances: [],
          protocol: 1,
          capabilities: [
            ['account.topology', topology],
            ['telemetry.quota_status', quota],
          ].map(([id, effect]) => ({
            id,
            effect,
            visibility: 'local',
            version: 1,
            input_schema: {},
          })),
        },
      },
    ],
  } as unknown as Snapshot
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['snapshot'], snapshot)
  const read = vi.fn(async (_node: string, action: Action, _input: Fields): Promise<unknown> => {
    if (action.capability.id === 'account.topology') return { accounts: [grant] }
    if (action.capability.id === 'telemetry.quota_status')
      return { items: [sample], total: 1, has_more: false }
    throw new Error('unexpected plugin')
  })
  const local = vi.fn(async () => ({ status: 'ok', result: { latest: [failed], history: [] } }))
  const api = { read, local, snapshot: vi.fn() }
  const workspace = {
    api,
    local: node,
    snapshot: remote ? { ...snapshot, node: peer } : snapshot,
    ...discover(snapshot, true),
  } as unknown as Dashboard
  const view = render(
    <QueryClientProvider client={client}>
      <NotificationListener api={workspace.api} />
      {settings && (
        <Workspace.Provider value={workspace}>
          <NotificationSettings />
        </Workspace.Provider>
      )}
    </QueryClientProvider>,
  )
  return { client, read, local, api, view, snapshot, user: userEvent.setup() }
}

it('never asks or polls by default and enables just the selected notification on click', async () => {
  const { user, read, local, api } = setup()
  expect(Desktop.requestPermission).not.toHaveBeenCalled()
  expect(read).not.toHaveBeenCalled()
  expect(local).not.toHaveBeenCalled()
  expect(api.snapshot).not.toHaveBeenCalled()
  expect(screen.getAllByRole('checkbox').every((box) => !(box as HTMLInputElement).checked)).toBe(true)
  await user.click(screen.getByLabelText('低额度'))
  expect(Desktop.requestPermission).toHaveBeenCalledTimes(1)
  await waitFor(() => expect(sent).toHaveBeenCalledTimes(1))
  expect(read).toHaveBeenCalledWith(
    'local',
    expect.objectContaining({ plugin: 'mock' }),
    { node: 'local', offset: 0, limit: 500 },
    expect.anything(),
  )
  expect(read).toHaveBeenCalledTimes(1)
  expect(local).not.toHaveBeenCalled()
  expect(sent.mock.calls[0][1].body).toContain('20%')
  await user.selectOptions(screen.getByLabelText('剩余额度提醒阈值'), '10')
  await waitFor(() =>
    expect(JSON.parse(localStorage.getItem('agentdrome.notifications.v1.local.quota')!).active).toEqual([]),
  )
  await user.selectOptions(screen.getByLabelText('剩余额度提醒阈值'), '20')
  await waitFor(() => expect(sent).toHaveBeenCalledTimes(2))
  await user.click(screen.getByLabelText('低额度'))
  await user.click(screen.getByLabelText('采集失败'))
  await waitFor(() => expect(sent).toHaveBeenCalledTimes(3))
  expect(local).toHaveBeenCalledWith({ action: 'jobs' }, expect.anything())
  expect(Desktop.requestPermission).toHaveBeenCalledTimes(1)
  expect(JSON.stringify([sent.mock.calls, localStorage])).not.toContain('private-marker')
})

it('reuses only local subscriptions even while a remote node is selected', async () => {
  Desktop.permission = 'granted'
  save('local', { low: true, expired: true })
  const { read, local, api } = setup({ remote: true })
  expect(screen.queryByText('桌面提醒')).toBeNull()
  await waitFor(() => expect(sent).toHaveBeenCalledTimes(2))
  expect(read.mock.calls.map(([node, action]) => [node, action.capability.id]).sort()).toEqual([
    ['local', 'account.topology'],
    ['local', 'telemetry.quota_status'],
  ])
  expect(local).not.toHaveBeenCalled()
  expect(api.snapshot).not.toHaveBeenCalled()
  expect(JSON.stringify([sent.mock.calls, localStorage])).not.toContain('private-marker')
})

it('uses complete pages and never treats stale success metrics as a current low balance', async () => {
  const { read, user } = setup({ role: 'node' })
  const expired = { ...sample, status: 'auth_expired', target_v2: { id: 'other', revision: 'b' } }
  read
    .mockResolvedValueOnce({ items: [expired], total: 2, has_more: true })
    .mockResolvedValueOnce({ items: [sample], total: 2, has_more: false })
  await user.click(screen.getByLabelText('授权过期'))
  await waitFor(() => expect(sent).toHaveBeenCalledTimes(1))
  expect(read.mock.calls.map(([, action, input]) => [action.capability.id, input.offset])).toEqual([
    ['telemetry.quota_status', 0],
    ['telemetry.quota_status', 1],
  ])
  expect(sent.mock.calls[0][0]).toContain('授权过期')
  await user.click(screen.getByLabelText('低额度'))
  await waitFor(() => expect(sent).toHaveBeenCalledTimes(2))
  expect(sent.mock.calls[1][1].body).toContain('1 项')
  expect(read).toHaveBeenCalledTimes(2)
})

it('checks resets again when enabling another alert on an existing status subscription', async () => {
  const clock = vi.spyOn(Date, 'now').mockReturnValue(now * 1000)
  const { read, user } = setup({ role: 'node' })
  const low = { ...sample, metrics: [{ label: 'weekly', percent: 95, reset_at: now + 1 }] }
  read.mockResolvedValueOnce({ items: [low], total: 1, has_more: false })
  await user.click(screen.getByLabelText('授权过期'))
  await waitFor(() => expect(localStorage.getItem('agentdrome.notifications.v1.local.auth')).toBeTruthy())
  clock.mockReturnValue((now + 2) * 1000)
  await user.click(screen.getByLabelText('低额度'))
  await waitFor(() => expect(localStorage.getItem('agentdrome.notifications.v1.local.quota')).toBeTruthy())
  expect(sent).not.toHaveBeenCalled()
  expect(read).toHaveBeenCalledTimes(1)
})

it('reads again before alerting when the local ledger capability returns', async () => {
  Desktop.permission = 'granted'
  save(self.id, { expired: true })
  const { client, read, snapshot } = setup({ role: 'node' })
  await waitFor(() => expect(localStorage.getItem('agentdrome.notifications.v1.local.auth')).toBeTruthy())
  const subscription = client.getQueryCache().find({ queryKey: ['notifications', self.id, 'mock', 'quota'] })
  act(() => {
    client.setQueryData(['snapshot'], { ...snapshot, plugins: [] })
  })
  await waitFor(() => expect(subscription?.getObserversCount()).toBe(0))
  read.mockResolvedValueOnce({ items: [], total: 0, has_more: false })
  act(() => save(self.id, { low: true }))
  await act(async () => {
    client.setQueryData(['snapshot'], snapshot)
  })
  await waitFor(() => expect(localStorage.getItem('agentdrome.notifications.v1.local.quota')).toBeTruthy())
  expect(sent).not.toHaveBeenCalled()
  expect(read).toHaveBeenCalledTimes(2)
})

it('rechecks cached expired grants and failed jobs before sending a newly enabled alert', async () => {
  const { client, read, local, user } = setup({ quota: 'write' })
  client.setQueryData(['read', self.id, 'mock', 'account.topology', '', 'default', {}], {
    accounts: [grant],
  })
  client.setQueryData(['local', self.id, 'jobs'], { latest: [failed], history: [] })
  read.mockResolvedValueOnce({ accounts: [] })
  local.mockResolvedValueOnce({ status: 'ok', result: { latest: [], history: [] } })
  await user.click(screen.getByLabelText('授权过期'))
  await user.click(screen.getByLabelText('采集失败'))
  for (const key of ['grants', 'jobs']) {
    await waitFor(() => expect(localStorage.getItem('agentdrome.notifications.v1.local.' + key)).toBeTruthy())
  }
  expect(sent).not.toHaveBeenCalled()
  expect(read).toHaveBeenCalledTimes(1)
  expect(local).toHaveBeenCalledTimes(1)
})

it('suppresses duplicate notifications after reload and re-arms on recovery', async () => {
  Desktop.permission = 'granted'
  save('local', { offline: true })
  const first = setup()
  await waitFor(() => expect(sent).toHaveBeenCalledTimes(1))
  first.view.unmount()
  const { client, snapshot, read, local } = setup()
  const storage = 'agentdrome.notifications.v1.local.nodes'
  const last = localStorage.getItem(storage)
  await waitFor(() => expect(localStorage.getItem(storage)).not.toBe(last))
  expect(sent).toHaveBeenCalledTimes(1)
  act(() => {
    client.setQueryData(['snapshot'], { ...snapshot, nodes: [{ ...peer, online: true }] })
  })
  await waitFor(() => expect(JSON.parse(localStorage.getItem(storage)!).active).toEqual([]))
  act(() => {
    client.setQueryData(['snapshot'], snapshot)
  })
  await waitFor(() => expect(sent).toHaveBeenCalledTimes(2))
  expect(read).not.toHaveBeenCalled()
  expect(local).not.toHaveBeenCalled()
})

it('ignores missing, conflicting or non-read capabilities and handles unsupported browsers', async () => {
  Desktop.permission = 'granted'
  save('local', { low: true, expired: true })
  const { read, local, view } = setup({ quota: 'refresh', topology: 'write' })
  expect(read).not.toHaveBeenCalled()
  expect(local).not.toHaveBeenCalled()
  view.unmount()
  vi.stubGlobal('Notification', undefined)
  const next = setup()
  expect(screen.getByText(/不支持桌面通知/)).toBeTruthy()
  expect(next.read).not.toHaveBeenCalled()
  expect(sent).not.toHaveBeenCalled()
})

it('does not opt in on denial, after logout or if permission is withdrawn', async () => {
  Desktop.requestPermission.mockImplementationOnce(async () => {
    Desktop.permission = 'denied'
    return 'denied'
  })
  const { read, user, view } = setup()
  await user.click(screen.getByLabelText('低额度'))
  await screen.findByText(/没有获得通知权限/)
  expect(read).not.toHaveBeenCalled()
  expect(localStorage.length).toBe(0)
  view.unmount()
  Desktop.permission = 'default'
  let allow!: (permission: string) => void
  Desktop.requestPermission.mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        allow = resolve
      }),
  )
  const pending = setup()
  await pending.user.click(screen.getByLabelText('低额度'))
  pending.view.unmount()
  await act(async () => {
    Desktop.permission = 'granted'
    allow('granted')
  })
  expect(localStorage.length).toBe(0)
  expect(sent).not.toHaveBeenCalled()
  save('local', { low: true })
  Desktop.permission = 'denied'
  const revoked = setup()
  expect(revoked.read).not.toHaveBeenCalled()
  expect(sent).not.toHaveBeenCalled()
})

it('does not emit any alert from a moving directory or a result from another host', async () => {
  const { user, read, client } = setup()
  read
    .mockResolvedValueOnce({ items: [sample], has_more: true })
    .mockResolvedValueOnce({ items: [sample], has_more: false })
  await user.click(screen.getByLabelText('低额度'))
  await waitFor(() => expect(read).toHaveBeenCalledTimes(2))
  expect(sent).not.toHaveBeenCalled()
  read.mockResolvedValueOnce({ items: [{ ...sample, node: peer.id }], has_more: false })
  await act(async () => {
    await client.invalidateQueries()
  })
  expect(read).toHaveBeenCalledTimes(3)
  expect(sent).not.toHaveBeenCalled()
  read.mockResolvedValueOnce({ items: [sample], has_more: false })
  await act(async () => {
    await client.invalidateQueries()
  })
  await waitFor(() => expect(sent).toHaveBeenCalledTimes(1))
})

it('cancels an outstanding late read after opt-out and stops future polling', async () => {
  const { user, read, client } = setup()
  let finish!: (data: unknown) => void
  read.mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        finish = resolve
      }),
  )
  await user.click(screen.getByLabelText('低额度'))
  await waitFor(() => expect(read).toHaveBeenCalledTimes(1))
  await user.click(screen.getByLabelText('低额度'))
  await act(async () => {
    finish({ items: [sample], has_more: false })
    await client.invalidateQueries()
  })
  expect(read).toHaveBeenCalledTimes(1)
  expect(sent).not.toHaveBeenCalled()
})

it('does not prompt if site storage is blocked', () => {
  vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
    throw new Error('blocked')
  })
  const { read, local } = setup()
  expect(screen.getByText(/浏览器已阻止站点存储/)).toBeTruthy()
  expect(read).not.toHaveBeenCalled()
  expect(local).not.toHaveBeenCalled()
  expect(Desktop.requestPermission).not.toHaveBeenCalled()
})

it('checks browser permission again after a cross-tab lock and handles desktop refusal', async () => {
  Desktop.permission = 'granted'
  save('local', { offline: true })
  const request = vi.fn((_name: string, work: () => void) => {
    Desktop.permission = 'denied'
    work()
  })
  vi.stubGlobal('navigator', { locks: { request } })
  await deliver('local', 'nodes', new Map([['peer', true]]), 1, 20, () => false)
  expect(request).toHaveBeenCalledTimes(1)
  expect(sent).not.toHaveBeenCalled()
  vi.unstubAllGlobals()
  vi.stubGlobal('isSecureContext', true)
  vi.stubGlobal('crypto', webcrypto)
  Desktop.permission = 'granted'
  vi.stubGlobal('Notification', Desktop)
  sent.mockImplementationOnce(() => {
    throw new Error('unsupported desktop notifications')
  })
  const { user } = setup()
  await screen.findByText(/已暂停提醒/)
  expect(sent).toHaveBeenCalledTimes(1)
  await user.click(screen.getByText('恢复桌面提醒'))
  await waitFor(() => expect(sent).toHaveBeenCalledTimes(2))
  expect(screen.queryByText(/已暂停提醒/)).toBeNull()
})

it('treats unknown data as inconclusive and ignores past resets, other nodes and stale values', () => {
  const row = (extra: Partial<Sample>) => quotaConditions([{ ...sample, ...extra }], self.id, 20, now)
  expect([...row({ node: 'elsewhere' }).low]).toEqual([])
  expect([...row({ at: now - 3601, last_success_at: now - 3601 }).low.values()]).toEqual([null])
  expect([...row({ at: now + 1 }).low.values()]).toEqual([null])
  expect([...row({ last_success_at: now - 1 }).low.values()]).toEqual([null])
  expect([...row({ metrics: [{ label: 'x', percent: 100, reset_at: now }] }).low.values()]).toEqual([null])
  expect([...row({ metrics: [{ label: 'x', remaining: 1 }] }).low.values()]).toEqual([null])
  expect([...row({ metrics: [{ label: 'x', total: 10, remaining: 2 }] }).low.values()]).toEqual([true])
  const fresh = { ...sample, at: now, metrics: [{ label: 'x', percent: 30 }] }
  const shared = quotaConditions(
    [{ ...sample, at: now - 30, last_success_at: now - 30 }, fresh],
    self.id,
    20,
    now,
  )
  expect([...shared.low.values()]).toEqual([false])
})

it('keeps auth evidence per binding even if another login sharing a pool succeeds later', () => {
  const expired: Sample = {
    ...sample,
    at: now - 10,
    status: 'auth_expired',
    target_v2: { ...sample.target_v2, id: 'native:current', revision: 'old' },
    metrics: [],
    last_success_at: undefined,
  }
  const checks = quotaConditions([sample, expired], self.id, 20, now)
  expect([...checks.expired.values()].sort()).toEqual([false, true])
  expect([...checks.low.values()]).toEqual([true])
})

it('compares successful sample times across a pool without alerting on a failed row’s old metrics', () => {
  const failure: Sample = {
    ...sample,
    status: 'timeout',
    target_v2: { ...sample.target_v2, id: 'native:current', revision: 'old' },
    last_success_at: now - 10,
  }
  const low = { ...sample, at: now - 5, last_success_at: now - 5 }
  for (const rows of [[low, failure], [failure, low]]) {
    expect([...quotaConditions(rows, self.id, 20, now).low.values()]).toEqual([true])
  }
  const later = { ...failure, last_success_at: now - 1 }
  expect([...quotaConditions([low, later], self.id, 20, now).low.values()]).toEqual([null])
})

it('de-duplicates all channels across tabs, suppresses repeats through uncertain states and re-arms', async () => {
  Desktop.permission = 'granted'
  save('local', { low: true, expired: true, offline: true, collection: true })
  for (const source of ['jobs', 'grants', 'auth', 'nodes', 'quota'] as const) {
    const before = sent.mock.calls.length
    const check = (state: boolean | null, at: number, cancel = false) =>
      deliver(self.id, source, new Map([['private-marker', state]]), at, 20, () => cancel)
    await Promise.all([check(true, 1), check(true, 1)])
    await check(null, 2)
    await check(true, 3)
    await check(false, 2)
    await check(true, 4)
    expect(sent.mock.calls.length).toBe(before + 1)
    await check(false, 5)
    await check(true, 6, true)
    expect(sent.mock.calls.length).toBe(before + 1)
    await check(true, 7)
    expect(sent.mock.calls.length).toBe(before + 2)
  }
  expect(JSON.stringify([sent.mock.calls, localStorage])).not.toContain('private-marker')
  expect([...jobConditions({ latest: [{ ...failed, status: 'running' }] })!.values()]).toEqual([null])
  expect([...jobConditions({ latest: [{ ...failed, status: 'cancelled' }] })!.values()]).toEqual([null])
  expect([...grantConditions({ accounts: [grant] })!.values()]).toEqual([true])
  expect([...peerConditions([self, peer], self.id).values()]).toEqual([true])
})
