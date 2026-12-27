// @vitest-environment jsdom
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { App } from '../src/App'
import { apiClient, deviceKey, rememberedToken, saveToken, tokenKey } from '../src/api'
import { acceptDevice } from '../src/local'
import type { Fields } from '../src/contracts'

const node = { id: 'home', name: 'Local', role: 'standalone', online: true, last_seen: 1 }
const snapshot = {
  node,
  nodes: [node],
  bindings: [],
  plugins: [
    {
      builtin: true,
      enabled: true,
      status: 'ready',
      manifest: {
        id: 'sync',
        name: 'Sync',
        protocol: 1,
        version: '1',
        apps: ['codex'],
        instances: ['default'],
        capabilities: ['telemetry.sync', 'telemetry.health'].map((id) => ({
          id,
          title: id,
          version: 1,
          visibility: 'public',
          effect: id.endsWith('.sync') ? 'refresh' : 'read',
          input_schema: {},
          output_schema: {},
        })),
      },
    },
  ],
}
const device = { id: 'd'.repeat(32), label: 'Lab', created_at: 1718000000, expires_at: 1718604800 }
const proof = 'device.' + device.id + '.' + 'a'.repeat(64)

function fixture() {
  const operations: Fields[] = []
  let remembered = false
  let queued: Fields = {}
  const saved = { usage: false, quota: false, seconds: 60 }
  let settings = { revision: 0, configured: false, saved, effective: saved, overrides: [] }
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    const command = JSON.parse(String(init.body || '{}'))
    const current = new Headers(init.headers).get('Authorization') === 'Bearer ' + proof
    if (new Headers(init.headers).get('Authorization') === 'Bearer expired')
      return Response.json({}, { status: 401 })
    const ok = (result: unknown) => Response.json({ status: 'ok', result })
    if (current && !remembered) return Response.json({}, { status: 401 })
    if (url.endsWith('/snapshot')) return Response.json(snapshot)
    if (url.includes('/audit')) return Response.json({ entries: [] })
    operations.push(command)
    if (command.capability === 'telemetry.health') return ok({ scheduled: false, usage: {}, pending: 0 })
    const sessions = { current: current ? device.id : null, devices: remembered ? [device] : [] }
    if (command.action === 'sessions') return ok(sessions)
    if (command.action === 'collection') return ok(settings)
    if (command.action === 'confirm') {
      if (queued.action === 'remember') {
        remembered = true
        return ok({ device, proof })
      }
      if (queued.action === 'revoke') {
        remembered = false
        return ok(device)
      }
      settings = { ...settings, configured: true, saved: queued.schedule as typeof saved, revision: 1 }
      settings.effective = settings.saved
      return ok(settings)
    }
    queued = command
    const result =
      queued.action === 'configure'
        ? { ...settings, effective: queued.schedule, saved: queued.schedule }
        : queued.action === 'revoke'
          ? device
          : command
    return Response.json({ status: 'preview', operation_id: 'oid', result })
  })
  saveToken('temporary')
  return operations
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  history.replaceState(null, '', '/')
  sessionStorage.clear()
  localStorage.clear()
  saveToken('')
})

it('guides first-time indexing without scanning on page refresh and confirms quota separately', async () => {
  const operations = fixture()
  const user = userEvent.setup()
  render(<App />)
  await user.click(await screen.findByRole('link', { name: '设置采集' }))
  await screen.findByText('配置本机索引')
  await user.click(screen.getByRole('button', { name: '刷新' }))
  expect(
    operations.every(
      (op) => op.capability === 'telemetry.health' || ['collection', 'sessions'].includes(String(op.action)),
    ),
  ).toBe(true)
  const usage = screen.getByRole('checkbox', { name: /读取本机会话用量/ }) as HTMLInputElement
  const quota = screen.getByRole('checkbox', { name: /联网查询配额/ }) as HTMLInputElement
  expect(usage.checked || quota.checked).toBe(false)
  await user.click(usage)
  await user.click(screen.getByRole('button', { name: '预览采集设置' }))
  let dialog = within(await screen.findByRole('dialog'))
  expect(dialog.getByText(/仅本机用量/)).toBeTruthy()
  expect(operations.at(-1)).toMatchObject({ action: 'configure', schedule: { usage: true, quota: false } })
  await user.click(dialog.getByRole('button', { name: '取消' }))
  expect(operations.some((item) => item.action === 'confirm')).toBe(false)
  await user.click(quota)
  await user.click(screen.getByRole('button', { name: '预览采集设置' }))
  dialog = within(await screen.findByRole('dialog'))
  expect(dialog.getByText(/此策略会定期联网查询配额.*当前原生登录/)).toBeTruthy()
  await user.click(dialog.getByRole('button', { name: '确认执行' }))
  await screen.findByText(/采集设置已保存/)
  expect(operations.filter((item) => item.action === 'confirm')).toEqual([
    { action: 'confirm', operation_id: 'oid' },
  ])
  expect(operations.some((item) => item.capability === 'telemetry.sync')).toBe(false)
})

it('remembers only the two-part device credential after confirmation and revokes it on request', async () => {
  fixture()
  const user = userEvent.setup()
  history.replaceState(null, '', '/#settings')
  const first = render(<App />)
  await user.type(await screen.findByLabelText('设备名称'), 'Lab')
  await user.click(screen.getByRole('button', { name: '记住此浏览器' }))
  const dialog = within(await screen.findByRole('dialog'))
  expect(dialog.getByText(/Lab.*7 天/)).toBeTruthy()
  expect(rememberedToken()).toBe('')
  await user.click(dialog.getByRole('button', { name: '确认执行' }))
  await screen.findByText('已记住此浏览器')
  expect(sessionStorage.getItem(tokenKey)).toBeNull()
  expect(localStorage.getItem(tokenKey)).toBeNull()
  expect(localStorage.getItem(deviceKey)).toBe(proof)
  expect(document.body.innerHTML).not.toContain(proof)
  first.unmount()
  // A different tab had a temporary login which expired during a restart.
  saveToken('expired')
  render(<App />)
  await screen.findByText('已记住此浏览器')
  expect(sessionStorage.getItem(tokenKey)).toBeNull()
  await user.click(await screen.findByRole('button', { name: '撤销' }))
  await user.click(await screen.findByRole('button', { name: '确认执行' }))
  await screen.findByText('连接控制台')
  expect(rememberedToken()).toBe('')
})

it('keeps the temporary login and discards a device when storage is blocked', async () => {
  const operations = fixture()
  const api = apiClient('temporary', vi.fn())
  await api.local({ action: 'remember' })
  await api.local({ action: 'confirm' })
  await expect(
    acceptDevice(api, { device, proof }, () => {
      throw new Error('denied')
    }),
  ).rejects.toThrow(/已撤销/)
  await waitFor(() => expect(operations.at(-2)).toEqual({ action: 'revoke', id: device.id }))
  expect(sessionStorage.getItem(tokenKey)).toBe('temporary')
})
