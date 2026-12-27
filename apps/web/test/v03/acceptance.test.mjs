import { expect, it } from 'vitest'
import { clickWait, networkWatch } from './acceptance/evidence.mjs'

function timeout(log) {
  return Object.assign(new Error('locator.click: Timeout 15000ms exceeded.\n' + log), { name: 'TimeoutError' })
}

it('reports only the final click blocker, including a wrapped Playwright error', () => {
  const failure = timeout([
    '  - waiting for getByRole("button", { name: "private-fixture" })',
    '  - locator resolved to <button>private-fixture</button>',
    '  - element is not enabled',
    '  - <div>private-fixture</div> intercepts pointer events',
  ].join('\n'))
  expect(clickWait(failure)).toBe('covered')
  expect(clickWait(new Error('panel action', { cause: failure }))).toBe('covered')
})

it('distinguishes a missing locator from a resolved control without copying its description', () => {
  const waiting = '  - waiting for getByRole("button", { name: "private-fixture" })'
  expect(clickWait(timeout(waiting))).toBe('no-match')
  expect(clickWait(timeout(waiting + '\n  - locator resolved to <button>private-fixture</button>'))).toBe('unknown')
  expect(clickWait(timeout('  - element is not enabled'))).toBe('disabled')
  expect(clickWait(new Error('database is locked'))).toBeUndefined()
})

it('forgets old network failures and ignores cancelled fetches without saving raw errors', () => {
  let now = 100
  const network = networkWatch(() => now)
  network.observe('net::ERR_ABORTED')
  expect(network.recent()).toBeUndefined()
  network.observe('net::ERR_NETWORK_CHANGED')
  now += 15_000
  network.observe('net::ERR_ABORTED')
  expect(network.recent()).toBe('network_changed')
  now += 5_001
  expect(network.recent()).toBeUndefined()
  network.observe('net::ERR_CONNECTION_RESET')
  expect(network.recent()).toBe('reset')
  network.observe('net::ERR_INTERNET_DISCONNECTED')
  expect(network.recent()).toBe('disconnected')
  network.observe('network private-fixture')
  expect(network.recent()).toBe('other')
})
