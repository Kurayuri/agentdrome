import { record } from '../contracts'
import { digest, ensure, message, sessionId } from './data'
import type { Summary } from './protocol'

const maxBytes = 2 * 1024 * 1024
const wrappedBytes = maxBytes + 11 // {"bundle":…}

function dialogue(data: unknown) {
  ensure(record(data) && Object.keys(data).length === 1 && record(data.bundle))
  const { bundle } = data
  ensure(
    Object.keys(bundle).length === 4 && bundle.format === 'agentdrome.reader' && bundle.version === 1 &&
    digest(bundle.sha256) && record(bundle.session),
  )
  const session = bundle.session
  ensure(
    Object.keys(session).length === 4 && sessionId(session.session_id) &&
    (session.parent_id === null || (sessionId(session.parent_id) && session.parent_id !== session.session_id)) &&
    typeof session.updated_at === 'number' && Number.isSafeInteger(session.updated_at) &&
    session.updated_at >= 0 && session.updated_at <= 253_402_300_799 &&
    Array.isArray(session.messages) && session.messages.length > 0 && session.messages.length <= 100_000 &&
    session.messages.every((row) => message(row) && Object.keys(row).length === 3) &&
    new TextEncoder().encode(JSON.stringify(bundle)).length <= maxBytes,
  )
  return { bundle, session, digest: bundle.sha256 }
}

export async function readBundle(file: File, signal: AbortSignal) {
  ensure(!signal.aborted && file.size > 0 && file.size <= wrappedBytes)
  const buffer = await new Promise<ArrayBuffer>((resolve, reject) => {
    const reader = new FileReader()
    const cancel = () => reader.abort()
    signal.addEventListener('abort', cancel, { once: true })
    reader.onloadend = () => {
      signal.removeEventListener('abort', cancel)
      if (!signal.aborted && reader.result instanceof ArrayBuffer) resolve(reader.result)
      else reject(new Error())
    }
    reader.readAsArrayBuffer(file)
  })
  const value: unknown = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(buffer))
  // The builtin independently checks its digest before issuing a write preview.
  return dialogue(value)
}

export function download(data: unknown, selected: Summary) {
  const { bundle, session, digest } = dialogue(data)
  ensure(
    !selected.partial && session.session_id === selected.session_id &&
    session.parent_id === selected.parent_id && session.updated_at === selected.updated_at &&
    Array.isArray(session.messages) && session.messages.length === selected.messages &&
    (selected.origin === 'live' || selected.id === 'i-' + digest),
  )
  const link = document.createElement('a')
  const url = URL.createObjectURL(new Blob([JSON.stringify({ bundle })], { type: 'application/json' }))
  try {
    link.href = url
    link.download = 'agentdrome-reader-' + digest.slice(0, 12) + '.json'
    link.click()
  } finally {
    URL.revokeObjectURL(url)
  }
}
