// Bridge v1 uses the host's 8 MiB limit including the terminating LF.
const limit = 8 * 1024 * 1024
const decoder = new TextDecoder('utf-8', { fatal: true })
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

function failure(id, code) {
  const error = { code: codes.get(code) ?? -32000, message: 'Cordis request failed', data: { code } }
  return { jsonrpc: '2.0', id, error }
}

async function* frames(input) {
  let bytes = 0
  let pieces = []
  for await (const chunk of input) {
    let pos = 0
    while (pos < chunk.length) {
      const lf = chunk.indexOf(10, pos)
      const end = lf === -1 ? chunk.length : lf
      bytes += end - pos
      check(bytes < limit, 'size_limit')
      pieces.push(chunk.subarray(pos, end))
      if (lf === -1) break
      let frame
      try {
        frame = JSON.parse(decoder.decode(Buffer.concat(pieces, bytes)))
      } catch {
        throw new Fault('parse_error')
      }
      bytes = 0
      pieces = []
      pos = lf + 1
      yield frame
    }
  }
  check(bytes === 0, 'parse_error')
}

function serialize(id, result) {
  let text
  try {
    text = JSON.stringify({ jsonrpc: '2.0', id, result }, (_, value) => {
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

// J01 uses one outstanding request. Keep framing and correlation independent
// of Cordis so bidirectional requests can reuse the same private pipe.
export async function serve(input, send, runtime) {
  let previous = 0
  try {
    for await (const frame of frames(input)) {
      fields(frame, ['jsonrpc', 'id', 'method', 'params'], 'invalid_request')
      const { id, method, params } = frame
      check(frame.jsonrpc === '2.0' && Number.isSafeInteger(id) && id > previous
        && typeof method === 'string', 'invalid_request')
      previous = id
      let response
      try {
        response = serialize(id, await runtime.request(method, params))
      } catch (error) {
        response = JSON.stringify(failure(id, error instanceof Fault ? error.code : 'invoke_failed'))
      }
      await send(response + '\n')
    }
  } catch (error) {
    if (error instanceof Fault) await send(JSON.stringify(failure(null, error.code)) + '\n')
    throw error
  }
}
