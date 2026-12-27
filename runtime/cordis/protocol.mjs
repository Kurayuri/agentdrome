// Bridge v1 uses the host's 8 MiB limit including the terminating LF.
const limit = 8 * 1024 * 1024
const maxPending = 32
// A mount acknowledges both declared and ready names. Even two arrays of
// 256 names (96 ASCII characters each) fit in a 64 KiB lifecycle frame.
const terminalLimit = 64 * 1024
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })
const codes = new Map([
  ['parse_error', -32700],
  ['invalid_request', -32600],
  ['method_not_found', -32601],
  ['invalid_params', -32602],
])

// Never put plugin exceptions, logs, inputs or paths into a response.
export class Fault extends Error {
  constructor(code) {
    super(code)
    this.code = code
  }
}

export function check(valid, code = 'invalid_params') {
  if (!valid) throw new Fault(code)
}

export function fields(value, names, code) {
  check(value !== null && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).length === names.length && names.every(key => Object.hasOwn(value, key)), code)
}

export function validId(value) {
  return typeof value === 'string' && /^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,95}$/.test(value)
}

function failure(id, error) {
  const code = error instanceof Fault ? error.code : 'invoke_failed'
  const details = { code: codes.get(code) ?? -32000, message: 'Cordis request failed', data: { code } }
  return JSON.stringify({ jsonrpc: '2.0', id, error: details })
}

async function* frames(input) {
  // A fixed scratch buffer also bounds memory for byte-at-a-time input.
  const scratch = Buffer.allocUnsafe(limit)
  let bytes = 0
  for await (const chunk of input) {
    let pos = 0
    while (pos < chunk.length) {
      const lf = chunk.indexOf(10, pos)
      const end = lf === -1 ? chunk.length : lf
      check(bytes + end - pos < limit, 'size_limit')
      bytes += chunk.copy(scratch, bytes, pos, end)
      if (lf === -1) break
      let frame
      try {
        frame = JSON.parse(decoder.decode(scratch.subarray(0, bytes)), (_, value) => {
          if (typeof value === 'number' && !Number.isFinite(value)) throw new Fault('parse_error')
          return value
        })
      } catch {
        throw new Fault('parse_error')
      }
      const size = bytes + 1
      bytes = 0
      pos = lf + 1
      yield { frame, size }
    }
  }
  check(bytes === 0, 'parse_error')
}

export function encode(frame) {
  let text
  try {
    text = JSON.stringify(frame, (_, value) => {
      const type = typeof value
      if (type === 'number' ? !Number.isFinite(value) : !['boolean', 'string', 'object'].includes(type)) {
        throw new Fault('invoke_failed')
      }
      return value
    })
  } catch {
    throw new Fault('invoke_failed')
  }
  check(Buffer.byteLength(text) < limit, 'size_limit')
  return text
}

// One bounded writer for replies and callbacks. Once writing starts, even a
// cancelled callback must finish the frame. No other write may interleave.
function writer(send, fail) {
  let count = 0
  let bytes = 0
  let tail = Promise.resolve()
  function write(text, ticket, charge = 0) {
    if (charge) {
      count++
      bytes += charge
    }
    tail = tail.then(async () => {
      if (ticket?.parent.status) return
      if (ticket) ticket.started = true
      await send(text + '\n')
      if (ticket) ticket.receipt.sent = true
    }).finally(() => {
      if (charge) {
        count--
        bytes -= charge
      }
    })
    tail.catch(fail)
    return tail
  }
  const fits = size => count < 64 && bytes + size <= 2 * limit
  function enqueue(text, ticket) {
    const size = Buffer.byteLength(text) + 1
    check(fits(size), 'busy')
    return write(text, ticket, size)
  }
  function reply(id, text) {
    // serve() holds each pending slot until its reply is written. Reserve
    // maxPending * terminalLimit separately from callback and bulk traffic
    // so one busy handler cannot tear down the pipe or lose a lifecycle ack.
    const size = Buffer.byteLength(text) + 1
    if (size <= terminalLimit) return write(text)
    if (!fits(size)) return write(failure(id, new Fault('busy')))
    return write(text, undefined, size)
  }
  return { enqueue, reply, flush: () => tail }
}

export async function serve(input, send, runtime) {
  let previous = 0
  let failed
  const pending = new Set()
  function fail(error) {
    if (failed) return
    failed = error
    input.destroy(error)
  }
  const { enqueue, reply, flush } = writer(send, fail)
  async function respond({ id, method, params }, size) {
    let text
    try {
      check(method === 'invoke' || size <= terminalLimit, 'size_limit')
      const result = await runtime.request(method, params, enqueue)
      text = encode({ jsonrpc: '2.0', id, result })
    } catch (error) {
      text = failure(id, error)
    }
    if (!failed) return reply(id, text)
  }

  try {
    for await (const { frame, size } of frames(input)) {
      check(frame?.jsonrpc === '2.0', 'invalid_request')
      if (typeof frame.id === 'string') {
        runtime.calls.reply(frame)
        continue
      }
      if (frame.method === 'cancel') {
        fields(frame, ['jsonrpc', 'method', 'params'], 'invalid_request')
        check(size <= terminalLimit, 'size_limit')
        runtime.calls.cancel(frame.params)
        continue
      }
      fields(frame, ['jsonrpc', 'id', 'method', 'params'], 'invalid_request')
      const { id, method } = frame
      check(Number.isSafeInteger(id) && id > previous && typeof method === 'string', 'invalid_request')
      previous = id
      // Never wait for a handler in this read loop. Its only way to make
      // progress may be an incoming callback reply or cancellation.
      if (pending.size >= maxPending) {
        enqueue(failure(id, new Fault('busy')))
        continue
      }
      const task = respond(frame, size)
      if (method !== 'invoke' && method !== 'event' && !pending.size) {
        await task
      } else {
        pending.add(task)
        task.then(() => pending.delete(task), fail)
      }
    }
    if (failed) throw failed
  } catch (error) {
    failed = error
    if (error instanceof Fault) await enqueue(failure(null, error))
    throw error
  } finally {
    await runtime.stop()
    await Promise.allSettled(pending)
    await flush()
  }
}
