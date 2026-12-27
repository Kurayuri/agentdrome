import { serve } from './protocol.mjs'
import { Runtime } from './runtime.mjs'

// Capture the wire before importing plugin code. A plugin is trusted local
// code, but incidental console output must not become a frame or leak inputs.
const write = process.stdout.write.bind(process.stdout)
const warn = process.stderr.write.bind(process.stderr)
let logged = false
function redact(_, encoding, callback) {
  if (!logged) warn('Cordis plugin log suppressed\n')
  logged = true
  if (typeof encoding === 'function') callback = encoding
  if (typeof callback === 'function') process.nextTick(callback)
  return true
}
process.stdout.write = process.stderr.write = redact

// A disconnected host cannot provide callback replies or clean up a wedged
// plugin. Give cooperative handlers and effects a bounded grace period.
let closing
function shutdown() {
  closing ??= setTimeout(() => process.exit(1), 2000)
}
function disconnect() {
  shutdown()
  process.stdin.destroy(new Error('Cordis channel closed'))
}
process.stdin.once('end', shutdown)
process.stdin.once('close', shutdown)
process.stdout.on('error', disconnect)
process.on('uncaughtException', disconnect)
process.on('unhandledRejection', disconnect)

const send = frame => new Promise((resolve, reject) => {
  write(frame, error => error ? reject(error) : resolve())
})
const runtime = new Runtime()
let status = 0
try {
  await serve(process.stdin, send, runtime)
} catch {
  status = 1
} finally {
  shutdown()
  try {
    await runtime.close()
  } catch {
    status = 1
  }
}
// EOF closes the private channel. Never keep timers running after the host left.
process.exit(status)
