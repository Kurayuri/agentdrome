// Package page boundaries in a real Chromium, served by a loopback-only server.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { chromium } from 'playwright'
import { build } from 'vite'

const web = resolve(import.meta.dirname, '../..')
const example = name => readFileSync(resolve(web, '../../examples/usage-brief/ui', name + '.html'), 'utf8')
const defaultPage = {
  node: 'synthetic-node', app: 'demo', instance: 'default', generation: '17', plugin: 'usage-brief-ts',
  capability: 'brief.show', effect: 'read', title: '用量简报', html: example('brief'),
  queries: ['brief.show', 'brief.help'], sha256: 'a'.repeat(64), epoch: 'synthetic-private-epoch',
}

async function site(outDir) {
  await build({
    root: web, configFile: false, publicDir: false, logLevel: 'error',
    esbuild: { jsx: 'automatic' },
    build: {
      outDir, modulePreload: false, rollupOptions: {
        input: join(import.meta.dirname, 'package-frame-fixture.mjs'), output: { entryFileNames: 'fixture.js' },
      },
    },
  })
  const html = readFileSync(join(web, 'index.html'), 'utf8')
    .replace('/src/main.tsx', '/fixture.js').replace(/<link[^>]*rel="icon"[^>]+>/, '')
  const assets = readdirSync(join(outDir, 'assets')).filter(name => /^frame-.*\.htm$/.test(name))
  assert.equal(assets.length, 1, 'The sandbox must be a separately served host document')
  const framePath = '/assets/' + assets[0]
  const frame = readFileSync(join(outDir, framePath), 'utf8')
  const hashes = {}
  for (const tag of ['style', 'script']) {
    const content = frame.split('<' + tag + '>')[1].split('</' + tag + '>')[0]
    const hash = createHash('sha256').update(content).digest('base64')
    assert(frame.includes(tag + "-src 'sha256-" + hash + "'"), 'Stale frame CSP hash for ' + tag)
    hashes[tag] = hash
  }
  assert.equal(frame.match(/http-equiv="Content-Security-Policy" content="([^"]+)"/)?.[1],
    "default-src 'none'; script-src 'sha256-" + hashes.script + "'; style-src 'sha256-" + hashes.style +
    "'; base-uri 'none'; form-action 'none'; frame-src 'none'; connect-src 'none'; worker-src 'none'")
  const pages = new Map([
    ['/', ['text/html', html]],
    ['/fixture.js', ['application/javascript', readFileSync(join(outDir, 'fixture.js'))]],
    [framePath, ['text/html', frame]],
  ])
  const credentials = []
  const server = createServer((req, res) => {
    const path = new URL(req.url, 'http://localhost').pathname
    if (path === framePath)
      for (const header of ['cookie', 'authorization', 'referer']) if (req.headers[header]) credentials.push(header)
    const item = pages.get(path)
    if (!item) return res.writeHead(404).end()
    res.writeHead(200, { 'Content-Type': item[0] + '; charset=utf-8', 'Cache-Control': 'no-store' })
    res.end(item[1])
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  return { server, pages, credentials, origin: 'http://127.0.0.1:' + server.address().port }
}

async function verify(page) {
  const records = () => page.evaluate(() => window.fixture.records())
  const show = (changes = {}, mode = '') => page.evaluate(options => window.fixture.show(options),
    { page: { ...defaultPage, ...changes }, mode })
  const area = page.getByRole('region', { name: '隔离插件页面' })
  const frame = area.frameLocator('iframe')
  const button = name => frame.getByRole('button', { name, exact: true })
  const content = async () => (await area.locator('iframe').elementHandle()).contentFrame()
  const entry = name => frame.getByLabel(name, { exact: true })

  const inert = defaultPage.html.replace('<main ', `<script>window.injected = true</script>
    <meta http-equiv="refresh" content="0;url=/untrusted" />
    <iframe src="/untrusted"></iframe><img src="/untrusted" />
    <form action="/untrusted"><input type="submit" /></form>
    <a target="_top" href="/untrusted">跳转</a>
    <main onclick="window.injected = true" `).replace('border-radius:16px',
      'border-radius:16px;background-image:url(/untrusted);position:fixed')
  await show({ html: inert })
  await button('读取简报').waitFor()
  assert.equal(await area.locator('iframe').getAttribute('sandbox'), 'allow-scripts')
  assert.equal(await area.locator('iframe').getAttribute('credentialless'), '')
  assert.equal(await area.locator('iframe').getAttribute('referrerpolicy'), 'no-referrer')
  const child = await content()
  const privacy = await child.evaluate(() => {
    let opaque = false, denied = 0
    try { void parent.document } catch { opaque = true }
    for (const read of [() => document.cookie, () => localStorage, () => sessionStorage]) {
      try { read() } catch { denied++ }
    }
    return { opaque, denied, origin: self.origin, referrer: document.referrer, script: !!window.injected,
      color: getComputedStyle(document.querySelector('main')).backgroundColor }
  })
  assert.deepEqual(privacy, { opaque: true, denied: 3, origin: 'null', referrer: '', script: false,
    color: 'rgb(239, 246, 245)' })
  assert.equal(await frame.locator('a,iframe,img,form,[onclick],meta[http-equiv=refresh]').count(), 0)
  assert.equal((await records()).calls.length, 0)
  await button('读取简报').click()
  await frame.getByText('17', { exact: true }).waitFor()
  await frame.getByText('0%', { exact: true }).waitFor()
  assert.deepEqual((await records()).calls, [{ capability: 'brief.show', input: {} }])
  const html = await child.content()
  for (const value of ['synthetic-private-row', 'synthetic-private-epoch', 'synthetic-node', '/untrusted'])
    assert(!html.includes(value))
  await button('读取说明').click()
  await frame.getByText('<b>只按文本显示</b>', { exact: true }).waitFor()
  assert.equal(await frame.locator('b').count(), 0)

  // Only the current window, matching session and exact action may read.
  const last = (await records()).last
  const next = { ...last, seq: last.seq + 1 }
  await page.evaluate(() => {
    const peer = document.createElement('iframe')
    peer.setAttribute('sandbox', 'allow-scripts')
    peer.setAttribute('name', 'other-document')
    document.body.append(peer)
  })
  const sibling = page.frame({ name: 'other-document' })
  assert(sibling)
  const send = (scope, message) => scope.evaluate(data => parent.postMessage(data, '*'), message)
  await send(sibling, next)
  await send(page, next)
  for (const changes of [{ seq: last.seq }, { session: 'stale' }, { generation: '999' }, { target: 'elsewhere' },
    { block: -1 }, { action: 'preview' }, { capability: 'telemetry.summary' }, { expression: ['value'] }, { extra: true }]) {
    await send(child, { ...next, ...changes })
  }
  await page.waitForFunction(() => window.fixture.records().last.extra === true)
  assert.equal((await records()).calls.length, 2)
  await button('读取说明').click()
  await page.waitForFunction(() => window.fixture.records().calls.length === 3)
  assert.equal((await records()).previews.length, 0)

  await show({ html: example('minimal'), plugin: 'example-brief', queries: ['brief.show'] })
  await button('读取请求数').click()
  await frame.getByText('17', { exact: true }).waitFor()
  await show({ html: example('quota'), plugin: 'example-offline-quota', capability: 'quota.check',
    queries: ['quota.check'] })
  await button('试算').click()
  await frame.getByText('是', { exact: true }).waitFor()
  await entry('本次申请').fill('7')
  await button('试算').click()
  await frame.getByText('否', { exact: true }).waitFor()
  assert.deepEqual((await records()).calls.at(-1), {
    capability: 'quota.check', input: { limit: 10, used: 4, requested: 7 },
  })
  await entry('本次申请').fill('0')
  await button('试算').click()
  await frame.getByText(/请核对输入/).waitFor()
  assert.equal((await records()).calls.length, 6)

  const write = { capability: 'example.save', effect: 'write', queries: [],
    html: '<main><section data-preview=""><label>数量<input type="number" name="count" value="3"/></label>' +
          '<button>直接写入</button></section></main>' }
  await show(write)
  await button('前往宿主预演').click()
  await frame.getByText(/请在宿主中核对/).waitFor()
  assert.equal(await button('直接写入').count(), 0)
  assert.deepEqual((await records()).previews, [{ count: 3 }])
  assert.equal((await records()).calls.length, 6)
  await show(write, 'no-preview')
  await page.getByText(/页面声明不兼容/).waitFor()
  await show({ queries: [] })
  await page.getByText(/页面声明不兼容/).waitFor()
  assert.equal(await area.count(), 0)

  await show({}, 'hold')
  await button('读取简报').click()
  await frame.getByText(/等待宿主核对/).waitFor()
  assert(await button('读取说明').isDisabled())
  const old = (await records()).last
  await show({ node: 'another-node' })
  await page.waitForFunction(() => window.fixture.records().aborted === 1)
  await button('读取简报').waitFor()
  await page.evaluate(() => window.fixture.release())
  await send(await content(), old)
  await button('读取简报').click()
  await frame.getByText('17', { exact: true }).waitFor()
  assert.equal(await frame.getByText('9999').count(), 0)
  assert.equal((await records()).calls.length, 8)
  await show({ node: 'another-node', epoch: 'revoked' }, 'revoke')
  await frame.getByText('未读取', { exact: true }).first().waitFor()
  await button('读取简报').click()
  await page.getByText(/页面连接已结束/).waitFor()
  assert.equal(await area.count(), 0)
  assert(!(await page.content()).includes('synthetic-private-error'))
  await show({ generation: '18' })
  await button('读取简报').waitFor()
  await page.evaluate(() => {
    const iframe = document.querySelector('section iframe')
    const url = new URL(iframe.src)
    url.searchParams.set('new-document', '1')
    iframe.src = url.href
  })
  await page.getByText(/页面连接已结束/).waitFor()
  await show({ generation: '19' })
  await button('读取简报').waitFor()
  await page.evaluate(() => window.fixture.show({ page: null }))
  await area.waitFor({ state: 'detached' })
}

async function verifyExpressions(page) {
  const area = page.getByRole('region', { name: '隔离插件页面' })
  const frame = area.frameLocator('iframe')
  const calls = async () => page.evaluate(() => window.fixture.records().calls)
  const baseline = (await calls()).length
  const show = async (rows, mode) => {
    await page.evaluate(() => window.fixture.show({ page: null }))
    await area.waitFor({ state: 'detached' })
    const fields = rows.map(([name, source]) =>
      '<label>值<output data-field="' + name + '" data-js="' + source + '"/></label>').join('')
    const html = '<main><section data-query="brief.show">' + fields + '<button>格式化</button></section></main>'
    await page.evaluate(options => window.fixture.show(options), { page: { ...defaultPage, html }, mode })
  }
  const run = async (rows, mode) => {
    const before = (await calls()).length
    await show(rows, mode)
    const button = frame.getByRole('button', { name: '格式化' })
    await button.waitFor()
    assert.equal((await calls()).length, before)
    assert.deepEqual(await frame.locator('output').allTextContents(), rows.map(() => '未读取'))
    await button.click()
    await frame.getByText('已读取', { exact: true }).waitFor()
    assert.deepEqual(await frame.locator('output').allTextContents(), rows.map(row => row[2]))
    assert.deepEqual((await calls()).slice(before), [{ capability: 'brief.show', input: {} }])
    assert.equal(await frame.locator('output *, [data-js]').count(), 0)
  }
  await show([['requests', 'value.length']])
  await page.getByText(/页面声明不兼容/).waitFor()
  assert.equal(await area.count(), 0)
  assert.equal((await calls()).length, baseline)
  const legacy = defaultPage.html.replace(/\s+data-js="[^"]*"/g, '')
  assert.notEqual(legacy, defaultPage.html)
  await page.evaluate(options => window.fixture.show(options), { page: { ...defaultPage, html: legacy } })
  await frame.getByRole('button', { name: '读取简报' }).click()
  await frame.getByText('0%', { exact: true }).waitFor()
  assert.deepEqual((await calls()).slice(baseline), [{ capability: 'brief.show', input: {} }])
  await run([
    ['quota_percent', "value === null ? '缺测' : value + '%'", '0%'],
    ['missing', "value === null ? '缺测' : value + '%'", '缺测'],
    ['requests', "value + 1.5 === 18.5 ? value + ' 次' : null + 1", '17 次'],
    ['requests', "value === '17' ? '文本' : value === 17 ? '数字' : '其他'", '数字'],
    ['requests', "'&lt;em&gt;' + value + '&lt;/em&gt;'", '<em>17</em>'],
    ['requests', 'value + 1.5', '18.5'],
    ['requests', 'value === 17', '是'],
    ['requests', 'value === 0', '否'],
    ['missing', 'value + 1', '未知'],
    ['missing', 'value + 1 === null', '未知'],
    ['requests', 'value ? 1 : 0', '未知'],
    ['requests', 'value + true', '未知'],
  ])
  await run([
    ['text', 'value', 'a'.repeat(1024)],
    ['text', "value + 'a'", '未知'],
    ['text', "(value + value) === 'x' ? 1 : 2", '未知'],
    ['veryLarge', 'value + value', '未知'],
    ['veryLarge', 'false ? value + value : 0', '0'],
  ], 'limits')
}

const directory = mkdtempSync(join(tmpdir(), 'ad-package-frame-'))
let browser, server
try {
  const siteInfo = await site(directory)
  server = siteInfo.server
  browser = await chromium.launch({ headless: true })
  const context = await browser.newContext()
  await context.addCookies([{ name: 'fixture', value: 'synthetic-private', url: siteInfo.origin, httpOnly: true }])
  const errors = []
  context.on('serviceworker', () => errors.push('unexpected service worker'))
  await context.route('**/*', route => {
    const url = new URL(route.request().url())
    if (url.origin === siteInfo.origin && siteInfo.pages.has(url.pathname)) return route.continue()
    errors.push('unexpected resource')
    return route.abort()
  })
  const page = await context.newPage()
  page.on('pageerror', error => errors.push(error.name))
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text().slice(0, 100)) })
  page.setDefaultTimeout(5000)
  await page.goto(siteInfo.origin)
  await verify(page)
  await verifyExpressions(page)
  assert.deepEqual(siteInfo.credentials, [])
  assert.deepEqual(errors, [])
  console.log('Package frame: bounded expressions, isolated documents, explicit reads, preview handoff and revocation passed')
} finally {
  await browser?.close()
  server?.close()
  rmSync(directory, { recursive: true, force: true })
}
