// @vitest-environment jsdom
import { createElement as h } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { ControlContext } from '../../src/management/control'
import { Services } from '../../src/management/services/Services'
import { validStatus } from '../../src/management/services/status'

const status = {
  manager_pid: 10, process_pid: 12, maintenance_pid: null, unexpected_exit: null,
  generation: 'e5bcceb7-634e-4c66-bdad-c5b268f3982f', latest: null, revision: 4, version: 'trial',
  unit: { name: 'agentdrome-32123456789abcde.service', state: 'disabled', background: false, linger: true },
  available: ['stop', 'restart', 'enable', 'uninstall', 'background'],
}

afterEach(cleanup)

function setup({ value = status, allowed = () => true } = {}) {
  const query = vi.fn(async () => value)
  const preview = vi.fn()
  const control = { node: { id: 'target' }, query, preview, allowed, actions: [{ id: 'service.status' }] }
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(h(QueryClientProvider, { client }, h(ControlContext.Provider, { value: control }, h(Services))))
  return { user: userEvent.setup(), query, preview }
}

it('rejects impossible process reports, foreign units and unrecognized buttons', () => {
  expect(validStatus(status)).toBe(true)
  for (const change of [
    { manager_pid: null }, { process_pid: null }, { manager_pid: 12 }, { maintenance_pid: 5 },
    { unit: { ...status.unit, name: 'other.service' } }, { available: ['exec'] },
    { available: ['start', 'start'] }, { latest: { stage: 'completed' } },
  ]) expect(validStatus({ ...status, ...change })).toBe(false)
})

it('does not read or offer controls without a status delegation', () => {
  const { query } = setup({ allowed: () => false })
  expect(screen.getByText('目标未委托服务查看权限。')).toBeTruthy()
  expect(query).not.toHaveBeenCalled()
  expect(screen.queryByRole('button')).toBeNull()
})

it('sends an empty typed preview without accepting unit, PID or path input', async () => {
  const { user, preview } = setup({ allowed: action => ['service.status', 'service.restart'].includes(action) })
  await user.click(await screen.findByRole('button', { name: '重启业务' }))
  expect(preview).toHaveBeenCalledExactlyOnceWith('service.restart', {})
  expect(screen.queryAllByRole('button')).toHaveLength(1)
  expect(screen.queryByRole('textbox')).toBeNull()
})

it('distinguishes a stopped process from the live maintenance console', async () => {
  const { user, preview } = setup({
    value: { ...status, process_pid: null, maintenance_pid: 22, available: ['start'], unexpected_exit: 123 },
  })
  await screen.findByText('业务已停止')
  expect(screen.getByText('维护端点 PID 22')).toBeTruthy()
  expect(screen.getByText(/意外退出/)).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '启动业务' }))
  expect(preview).toHaveBeenCalledExactlyOnceWith('service.start', {})
})
