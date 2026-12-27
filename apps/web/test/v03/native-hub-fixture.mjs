// The unmodified v1 feed uses fixed HTTPS hosts. A private build of the
// original plugin adds reqwest's native CA and proxy features for this run.
// No system trust changes, URL switches, simulated plugin or host handlers.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { createServer as createHttpsServer } from 'node:https'
import { homedir, networkInterfaces, tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { copyPlugins, copyProgram, digest, distribution } from './distribution-fixture.mjs'

const root = resolve(import.meta.dirname, '../../../..')
const feed = 'antigravity-hub-auto-updater-974169037036.us-central1.run.app'
const storage = 'storage.googleapis.com'

export function runIsolated(script) {
  const work = mkdtempSync(join(tmpdir(), 'agentdrome-hub-'))
  try {
    const bin = resolve(process.env.AGENTDROME_TEST_BIN || join(root, 'target/debug/agentdrome'))
    const stock = resolve(process.env.AGENTDROME_TEST_PLUGINS || dirname(bin))
    const { table } = distribution(bin)
    const antigravity = table.plugins.find(plugin => plugin.id === 'antigravity')
    assert(antigravity)
    const plugins = join(work, 'plugins')
    mkdirSync(plugins, { mode: 0o700 })
    copyPlugins(table, stock, plugins)
    const build = join(work, 'build')
    const cargo = ['build', '--locked', '--offline', '--quiet', '--target-dir', build]
    const env = { ...process.env, CARGO_PROFILE_DEV_DEBUG: '0' }
    execFileSync('cargo', [...cargo,
      '-p', 'agentdrome-antigravity', '--bin', 'agentdrome-antigravity',
      '--features', 'reqwest/rustls-tls-native-roots,reqwest/system-proxy',
    ], { cwd: root, stdio: 'inherit', env })
    const variant = join(plugins, 'agentdrome-antigravity')
    copyProgram(join(build, 'debug/agentdrome-antigravity'), variant)
    const hash = digest(variant)
    assert.notEqual(hash, antigravity.sha256, 'Expected a dedicated TLS test binary')
    antigravity.sha256 = hash
    const index = join(work, 'agentdrome-distribution.json')
    writeFileSync(index, JSON.stringify(table), { mode: 0o600 })
    execFileSync('cargo', [...cargo, '-p', 'agentdrome', '--bin', 'agentdrome'], {
      cwd: root, stdio: 'inherit', env: { ...env, AGENTDROME_DISTRIBUTION: index },
    })
    copyProgram(join(build, 'debug/agentdrome'), join(plugins, 'agentdrome'))
    execFileSync('bwrap', [
      '--unshare-net', '--unshare-pid', '--die-with-parent', '--ro-bind', '/', '/',
      '--proc', '/proc', '--dev', '/dev', '--bind', work, work,
      '--', process.execPath, script, '--isolated',
    ], {
      cwd: root, stdio: 'inherit', env: {
        HOME: work, TMPDIR: work, LANG: 'C.UTF-8', PATH: process.env.PATH,
        PLAYWRIGHT_BROWSERS_PATH: process.env.PLAYWRIGHT_BROWSERS_PATH || join(homedir(), '.cache/ms-playwright'),
        AGENTDROME_TEST_BIN: bin, AGENTDROME_TEST_PLUGINS: stock,
        AGENTDROME_TEST_PACKAGE_BUILD: process.env.AGENTDROME_TEST_PACKAGE_BUILD || '',
        AGENTDROME_TEST_WEB: resolve(process.env.AGENTDROME_TEST_WEB || join(root, 'apps/web/dist')),
      },
    })
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
}

function certificate(dir) {
  const openssl = (...args) => execFileSync('openssl', args, { cwd: dir, stdio: 'pipe' })
  const key = ['-newkey', 'rsa:2048', '-nodes']
  openssl('req', '-x509', ...key, '-days', '1', '-subj', '/CN=Private Hub fixture CA',
    '-addext', 'basicConstraints=critical,CA:TRUE', '-keyout', 'ca.key', '-out', 'ca.pem')
  openssl('req', '-new', ...key, '-subj', '/CN=Private Hub fixture', '-keyout', 'leaf.key', '-out', 'leaf.csr')
  writeFileSync(join(dir, 'extensions'), [
    'basicConstraints=critical,CA:FALSE', 'extendedKeyUsage=serverAuth',
    'subjectAltName=DNS:' + feed + ',DNS:' + storage,
  ].join('\n'))
  openssl('x509', '-req', '-in', 'leaf.csr', '-CA', 'ca.pem', '-CAkey', 'ca.key', '-set_serial', '1',
    '-days', '1', '-extfile', 'extensions', '-out', 'leaf.pem')
  return { cert: readFileSync(join(dir, 'leaf.pem')), key: readFileSync(join(dir, 'leaf.key')) }
}

// Storage metadata uses the Castagnoli polynomial and big-endian bytes.
// Keep this test independent of tools omitted from the source archive.
function storageChecksum(bytes) {
  let crc = 0xffffffff
  for (const byte of bytes) {
    crc ^= byte
    for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ ((crc & 1) ? 0x82f63b78 : 0)
  }
  const value = Buffer.alloc(4)
  value.writeUInt32BE(~crc >>> 0)
  return value.toString('base64')
}

// Ordinary local ELF files supply real architecture, size and checksums.
// No fixture binary is ever launched by this scenario.
function release(version, generation, binary) {
  const arch = { x64: 'x64', arm64: 'arm64' }[process.arch]
  assert(arch)
  const bytes = readFileSync(binary)
  const crc32c = storageChecksum(bytes)
  const object = 'antigravity-hub/' + version + '-99/unsigned/language_server-linux-' + arch
  return {
    version, bytes, sha256: createHash('sha256').update(bytes).digest('hex'),
    metadata: { size: String(bytes.length), crc32c, generation },
    metaPath: '/storage/v1/b/antigravity-public/o/' + encodeURIComponent(object) + '?fields=size,crc32c,generation',
    downloadPath: '/antigravity-public/' + object + '?generation=' + generation,
  }
}

export async function mirror() {
  assert.deepEqual(Object.keys(networkInterfaces()), ['lo'], 'The mirror requires an isolated network namespace')
  const dir = mkdtempSync(join(tmpdir(), 'cert-'))
  const releases = [release('1.0.0', '41', '/usr/bin/true'), release('2.0.0', '42', '/usr/bin/false')]
  const calls = []
  const errors = []
  let current = releases[0]
  const server = createHttpsServer(certificate(dir), (request, response) => {
    const host = request.headers.host
    const send = (name, data) => {
      calls.push(name)
      response.writeHead(200, { Connection: 'close' })
      response.end(Buffer.isBuffer(data) ? data : JSON.stringify(data))
    }
    if (request.method === 'GET' && request.socket.servername === host) {
      if (host === feed && request.url === '/releases') return send('index', [
        { version: '3.0.0-rc.1', execution_id: '100' }, { version: current.version, execution_id: '99' },
      ])
      if (host === storage && request.url === current.metaPath) return send('metadata', current.metadata)
      if (host === storage && request.url === current.downloadPath) return send('download', current.bytes)
    }
    errors.push('unexpected request')
    response.writeHead(404).end()
  })
  server.on('tlsClientError', error => errors.push(error.code))
  // Terminate each allowed CONNECT locally. No resolver, upstream client,
  // socket forwarding or default route exists in this fixture.
  const listener = createServer((_request, response) => response.writeHead(405).end())
  listener.on('connect', (request, socket, head) => {
    if (![feed + ':443', storage + ':443'].includes(request.url)) {
      errors.push('unexpected authority')
      return socket.destroy()
    }
    socket.write('HTTP/1.1 200 Connection Established\r\n\r\n')
    if (head.length) socket.unshift(head)
    server.emit('connection', socket)
  })
  listener.listen(0, '127.0.0.1')
  await once(listener, 'listening')
  const plugins = join(tmpdir(), 'plugins')
  const bin = join(plugins, 'agentdrome')
  return {
    bin,
    env: {
      SSL_CERT_FILE: join(dir, 'ca.pem'), HTTPS_PROXY: 'http://127.0.0.1:' + listener.address().port,
      NO_PROXY: '127.0.0.1,localhost',
    },
    releases, calls, errors,
    offer(index) { current = releases[index] },
    restoreStock() {
      // Only after host.stop(). Preserve the node home and executable path,
      // replacing both the TLS test host and its programs with stock bytes.
      const stock = process.env.AGENTDROME_TEST_BIN
      copyPlugins(distribution(stock).table, process.env.AGENTDROME_TEST_PLUGINS, plugins)
      copyProgram(stock, bin)
      assert.equal(digest(bin), digest(stock))
    },
    close() { if (listener.listening) listener.close() },
  }
}
