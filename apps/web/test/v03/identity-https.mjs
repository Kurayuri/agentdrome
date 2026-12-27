// Synthetic reverse proxy with an isolated, disposable certificate. Only the
// test context accepts this self-signed fixture on the loopback listener.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { request } from 'node:http'
import { createServer } from 'node:https'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { button, createHost, loginAdmin, reauthenticate, registerAdmin, virtualAuthenticator } from './identity-fixture.mjs'

export async function verifyHttps(browser) {
  const temp = mkdtempSync(join(tmpdir(), 'agentdrome-tls-'))
  let proxy, host, context
  try {
    const cert = join(temp, 'test.pem')
    const key = join(temp, 'key.pem')
    execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:P-256',
      '-nodes', '-keyout', key, '-out', cert, '-days', '1', '-subj', '/CN=localhost',
      '-addext', 'subjectAltName=DNS:localhost'], { stdio: 'ignore' })
    proxy = createServer({ cert: readFileSync(cert), key: readFileSync(key) }, (req, res) => {
      if (!host || req.headers.host !== authority || req.url === '/internal') return res.writeHead(403).end()
      const backend = request({
        hostname: '127.0.0.1', port: host.port, path: req.url, method: req.method, headers: req.headers,
      }, upstream => {
        res.writeHead(upstream.statusCode, upstream.headers)
        upstream.pipe(res)
      })
      backend.on('error', () => res.writeHead(502).end())
      req.pipe(backend)
    })
    proxy.listen(0, '127.0.0.1')
    await once(proxy, 'listening')
    const authority = 'localhost:' + proxy.address().port
    const origin = 'https://' + authority
    host = await createHost({ role: 'hub', name: 'HTTPS Hub', env: { AGENTDROME_CONSOLE_ORIGIN: origin } })
    const target = { origin, state: host.state }
    context = await browser.newContext({ ignoreHTTPSErrors: true, serviceWorkers: 'block' })
    await context.route('**/*', route =>
      [origin, host.origin].includes(new URL(route.request().url()).origin) ? route.continue() : route.abort())
    const page = await context.newPage()
    page.setDefaultTimeout(10_000)
    await virtualAuthenticator(page)
    await page.goto(host.origin)
    await page.getByRole('alert').filter({ hasText: 'HTTPS' }).waitFor()
    assert.equal(await page.getByLabel('一次性引导码').count(), 0)
    await registerAdmin(page, target)
    await reauthenticate(page)
    assert((await context.cookies()).some(cookie => cookie.name.startsWith('ad_admin_') &&
      cookie.secure && cookie.httpOnly && cookie.domain === 'localhost'))
    // Fault injection: a retained session proof cannot authorize a browser
    // whose cookie storage has been cleared.
    await context.clearCookies()
    await page.reload()
    await button(page, '使用通行密钥登录').waitFor()
    assert.equal(await button(page, '登录与权限').count(), 0)
    await loginAdmin(page)
  } finally {
    await context?.close()
    await host?.close()
    proxy?.close()
    rmSync(temp, { recursive: true, force: true })
  }
}
