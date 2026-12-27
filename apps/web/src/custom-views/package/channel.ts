import type { Fields } from '../../contracts'
import { inputs, project, type Layout, type PackagePage } from './template'

export interface Handlers {
  query: (id: string, input: Fields, signal: AbortSignal) => Promise<unknown>
  preview?: (input: Fields) => void
}

export function randomId() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), byte => byte.toString(16).padStart(2, '0')).join('')
}

function exact(value: Fields, names: string[]) {
  return Object.keys(value).length === names.length && names.every(name => Object.hasOwn(value, name))
}

const OPEN = ['type', 'session']
const CALL = ['type', 'session', 'target', 'generation', 'seq', 'block', 'action', 'capability', 'values']

// Only the current frame's window may initiate an operation. Replies travel
// over a port created by that document, never to a newly navigated window.
export function connect(frame: HTMLIFrameElement, session: string, page: PackagePage, layout: Layout,
  handlers: () => Handlers, expired: () => void) {
  // The fresh target alias is bound to this immutable node/app/instance
  // snapshot. The child has no way to choose an actual destination or epoch.
  const target = randomId()
  const generation = page.generation
  let port: MessagePort | undefined
  let controller: AbortController | undefined
  let closed = false
  let loaded = false
  let next = 1
  let timer = window.setTimeout(revoke, 10_000)

  function cleanup() {
    if (closed) return
    closed = true
    clearTimeout(timer)
    window.removeEventListener('message', receive)
    window.removeEventListener('pagehide', revoke)
    window.removeEventListener('offline', revoke)
    frame.removeEventListener('load', load)
    controller?.abort()
    port?.close()
    port = undefined
  }

  function revoke() {
    if (closed) return
    cleanup()
    expired()
  }

  function load() {
    if (loaded) revoke()
    loaded = true
  }

  function open(connection: MessagePort) {
    clearTimeout(timer)
    port = connection
    port.onmessageerror = revoke
    port.onmessage = ({ data }) => {
      if (closed) return
      if (data === 'closed') return revoke()
      if (Number.isSafeInteger(data)) frame.height = String(Math.max(160, Math.min(720, data)))
    }
    port.postMessage({ type: 'render', session, target, generation, layout })
  }

  function receive(event: MessageEvent) {
    if (closed || !event.isTrusted || !frame.isConnected || event.origin !== 'null' || !frame.contentWindow ||
        event.source !== frame.contentWindow) return
    const data = event.data
    if (!data || typeof data !== 'object' || Array.isArray(data) || data.session !== session) return
    if (!port) {
      if (data.type === 'ad.page.open' && exact(data, OPEN) && event.ports.length === 1) open(event.ports[0])
      return
    }
    if (controller || event.ports.length || !exact(data, CALL) || data.type !== 'ad.page.call' ||
        data.target !== target || data.generation !== generation || data.seq !== next ||
        !Number.isSafeInteger(data.block)) return
    const block = layout.blocks[data.block]
    if (!block || data.action !== block.action || data.capability !== block.capability) return
    if (block.action === 'query' ? !page.queries.includes(block.capability)
      : page.capability !== block.capability || page.effect === 'read' || !handlers().preview) return
    const input = inputs(block, data.values)
    const seq = next++
    if (!input) {
      port.postMessage({ seq, status: 'invalid' })
      return
    }
    void dispatch(seq, block, input)
  }

  async function dispatch(seq: number, block: Layout['blocks'][number], input: Fields) {
    controller = new AbortController()
    timer = window.setTimeout(revoke, 30_000)
    try {
      if (block.action === 'preview') {
        handlers().preview!(input)
        // No operation result, ticket or confirmation authority enters the page.
        port?.postMessage({ seq, status: 'preview' })
        return
      }
      const result = await handlers().query(block.capability, input, controller.signal)
      if (!closed && frame.isConnected) port?.postMessage({ seq, status: 'ok', values: project(block, result) })
    } catch {
      // An error may indicate a revoked grant or changed package. Discard the
      // entire document and all prior readings, including those of other blocks.
      revoke()
    } finally {
      clearTimeout(timer)
      controller = undefined
    }
  }

  window.addEventListener('message', receive)
  window.addEventListener('pagehide', revoke)
  window.addEventListener('offline', revoke)
  frame.addEventListener('load', load)
  return cleanup
}
