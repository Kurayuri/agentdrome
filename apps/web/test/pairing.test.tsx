// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it, vi } from 'vitest'
import { PairingGuide } from '../src/PairingGuide'

const local = {
  id: 'sample',
  name: 'Device $(untrusted)',
  role: 'standalone',
  online: true,
  last_seen: 1,
} as const

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('prepares the correct offline instructions without sending a pairing command', async () => {
  const user = userEvent.setup()
  const request = vi.fn()
  vi.stubGlobal('fetch', request)
  render(<PairingGuide local={local} paired={false} />)
  await user.click(screen.getByText(/配对向导/))
  const download = () =>
    decodeURIComponent(screen.getByRole('link', { name: '下载本机步骤' }).getAttribute('href')!)
  expect(download()).toContain('agentdrome pair review node.public.json')
  expect(download()).not.toContain('--endpoint')
  expect(download()).not.toContain('untrusted')
  const next = () => user.click(screen.getByRole('button', { name: '下一步' }))
  await next()
  await user.selectOptions(screen.getByLabelText('本机将作为'), 'node')
  expect(screen.getByText(/init --role node/)).toBeTruthy()
  expect(download()).toContain('hub.public.json --fingerprint "$PEER_FINGERPRINT" --endpoint "$HUB_ENDPOINT"')
  await next()
  expect(screen.getByText(/agentdrome pair review/)).toBeTruthy()
  await next()
  expect(screen.getByText(/--expect "\$PAIR_PLAN"/)).toBeTruthy()
  await next()
  expect(screen.getByText('agentdrome nodes')).toBeTruthy()
  expect(request).not.toHaveBeenCalled()
})

it('does not suggest adding another hub to an already paired node', async () => {
  render(<PairingGuide local={{ ...local, role: 'node' }} paired={true} />)
  await userEvent.click(screen.getByText(/配对向导/))
  expect(screen.getByText(/旧批次不会自动转交新中心/)).toBeTruthy()
  expect(screen.queryByRole('link')).toBeNull()
})
