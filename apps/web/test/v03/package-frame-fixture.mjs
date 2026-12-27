// The fixture stands in for the parent-side callbacks only. The page, CSP,
// frame, transport and DOM implementation are the actual production modules.
import { createElement, StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { PackageFrame } from '../../src/custom-views/package/PackageFrame.tsx'

const root = createRoot(document.getElementById('root'))
const calls = []
const previews = []
let last, resolve, aborted = 0

addEventListener('message', event => {
  if (event.data?.type === 'ad.page.call' && event.source === document.querySelector('iframe')?.contentWindow) {
    last = event.data
  }
})

window.fixture = {
  records: () => ({ calls, previews, aborted, last }),
  release: () => resolve?.({ requests: 9999 }),
  show({ page, mode }) {
    async function query(capability, input, signal) {
      calls.push({ capability, input })
      if (mode === 'limits') return { text: 'a'.repeat(1024), veryLarge: Number.MAX_VALUE }
      if (mode === 'hold') {
        signal.addEventListener('abort', () => { aborted++ })
        return new Promise(done => { resolve = done })
      }
      if (mode === 'revoke') throw new Error('synthetic-private-error')
      if (capability === 'quota.check') {
        const available = Math.max(0, input.limit - input.used)
        return { available, allowed: available >= input.requested }
      }
      if (capability === 'brief.help') return { message: '<b>只按文本显示</b>' }
      return { requests: 17, quota_percent: 0, unrelated: 'synthetic-private-row' }
    }
    const preview = mode === 'no-preview' ? undefined : input => previews.push(input)
    root.render(createElement(StrictMode, null, page && createElement(PackageFrame, { page, query, preview })))
  },
}
