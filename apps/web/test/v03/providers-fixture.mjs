// Actual user controls, disposable Linux client and loopback-only provider.
// There is no direct management call or persistent browser state injection.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { createServer } from 'node:http'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, review } from './pairing-fixture.mjs'
import { clientScript } from './instances-fixture.mjs'

export const client = clientScript({
  setup: `
import re, urllib.request, urllib.error
probe = next((arg for arg in args if arg.startswith('model_provider=')), None)
if probe:
    provider = json.loads(probe.split('=',1)[1])
    assert provider == 'agentdrome_proxy' and not (home/'auth.json').exists()
    assert home.parent == root / 'state' and home.name.startswith('proxy-run-')
    pattern = 'model_providers.' + provider + '='
    definition = next(arg[len(pattern):] for arg in args if arg.startswith(pattern))
    assert 'request_max_retries=0' in definition and 'stream_max_retries=0' in definition
    assert 'env_key="AGENTDROME_PROXY_KEY"' in definition and 'wire_api="responses"' in definition
    target = re.search('base_url="([^"]+)"',definition).group(1)
    assert re.fullmatch(r'http://127[.]0[.]0[.]1:[0-9]+/proxy/codex/v1', target)
    key = os.environ['AGENTDROME_PROXY_KEY']
    assert key.startswith('adp-') and key not in ' '.join(args)
    config['model_providers']={provider:{
        'name':'Agentdrome', 'base_url':target, 'env_key':'AGENTDROME_PROXY_KEY', 'wire_api':'responses',
        'request_max_retries':0,'stream_max_retries':0}}
else:
    assert not os.environ.get('AGENTDROME_PROXY_KEY') and not os.environ.get('OPENAI_BASE_URL')
    assert 'agentdrome_proxy' not in ' '.join(args)
`,
  turn: `
if provider == 'agentdrome_proxy':
    body = json.dumps(dict(model=model,input=text)).encode()
    def request_once(_):
        req = urllib.request.Request(target+'/responses',data=body,headers={
            'Content-Type':'application/json','Authorization':'Bearer '+key})
        try:
            client = urllib.request.build_opener(urllib.request.ProxyHandler({}))
            with client.open(req,timeout=6) as reply:
                assert reply.status == 200 and json.load(reply)['model'] == model
                return '模拟上游已完成'
        except urllib.error.HTTPError as failure:
            return '代理返回 ' + str(failure.code)
        except OSError:
            return '代理连接已关闭'
    if text == 'W16 申请两个并发位置':
        from concurrent.futures import ThreadPoolExecutor
        with ThreadPoolExecutor(max_workers=2) as workers:
            answer = ' / '.join(workers.map(request_once, range(2)))
    else:
        answer = request_once(0)
`,
})

export async function upstream() {
  const credential = 'mock-key-' + randomUUID()
  const calls = []
  let drop = false
  let dropOnce = false
  let paused
  const server = createServer(async (req, res) => {
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : {}
    const authorized = req.headers.authorization === 'Bearer ' + credential
    calls.push({ method: req.method, path: req.url, model: body.model, authorized,
      ...(typeof body.store === 'boolean' && { store: body.store }) })
    res.setHeader('Content-Type', 'application/json')
    if (!authorized) {
      res.writeHead(403)
      return res.end('{}')
    }
    if (req.method === 'GET' && req.url === '/v1/models') {
      return res.end(JSON.stringify({ data: [{ id: 'proxy-model' }, { id: 'other-model' }] }))
    }
    if (req.method !== 'POST' || req.url !== '/v1/responses') {
      res.writeHead(404)
      return res.end('{}')
    }
    if (drop || dropOnce) {
      dropOnce = false
      return req.socket.destroy()
    }
    if (paused) await paused
    res.end(JSON.stringify({ id: 'resp_synthetic', status: 'completed', model: body.model,
      usage: { input_tokens: 12, output_tokens: 3 } }))
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  return {
    endpoint: 'http://127.0.0.1:' + server.address().port + '/v1',
    credential, calls, dropReplies: () => { drop = true }, dropNextReply: () => { dropOnce = true },
    holdResponses() {
      let release
      paused = new Promise(resolve => { release = resolve })
      return () => { paused = undefined; release() }
    },
    close: async () => {
      const closed = once(server, 'close')
      server.close()
      server.closeAllConnections()
      await closed
    },
  }
}

export async function openProviders(page, tab = '供应商目录') {
  await page.bringToFront()
  const panel = management(page)
  if (!await panel.isVisible()) await button(page, '管理中心').click()
  await button(panel, '供应商与代理').click()
  await button(panel, tab).click()
  return panel
}

export async function addCredential(page, { name, endpoint, credential }, { cancel = false } = {}) {
  const panel = management(page)
  await button(panel, '添加 API 账号').click()
  const form = panel.getByRole('form', { name: '登记目标 API 账号' })
  await form.getByLabel('API 账号名称').fill(name + ' 凭据')
  await form.getByLabel('上游地址').fill(endpoint)
  if (await button(form, '验证后输入密钥').isVisible()) await button(form, '验证后输入密钥').click()
  const password = form.getByLabel('API 密钥', { exact: true })
  assert.equal(await password.getAttribute('type'), 'password')
  await password.fill(credential)
  await button(form, '预览账号登记').click()
  await review(page, { cancel, expected: [name, endpoint, 'providers.credentials'], privateText: credential })
  if (cancel) {
    if (await form.isVisible()) {
      assert.equal(await password.inputValue(), '')
      await button(form, '放弃编辑').click()
    }
  } else {
    await panel.getByText(name + ' 凭据 · API 账号 · 修订 1 · 已登记').waitFor()
  }
}

export async function addProvider(page, { name, model }) {
  const panel = management(page)
  await button(panel, '新增供应商').click()
  await panel.getByLabel('供应商名称', { exact: true }).fill(name)
  await panel.getByLabel('完整模型 ID', { exact: true }).fill(model)
  await button(panel, '预览保存供应商').click()
  await review(page, { expected: [name, model, 'providers.catalog'] })
  await panel.getByRole('article', { name, exact: true }).waitFor()
}

export async function enableProxy(page, { name, model, endpoint }) {
  const panel = management(page)
  await button(panel.getByRole('article', { name, exact: true }), '选择此供应商').click()
  await button(panel, '预览启用代理').click()
  await review(page, { expected: [model, endpoint, 'providers.configure'] })
  await panel.getByText('代理已就绪 · ' + model, { exact: true }).waitFor()
}

export async function configureProvider(page, details) {
  await openProviders(page)
  await addCredential(page, details)
  await addProvider(page, details)
  await enableProxy(page, details)
  await closeManagement(page)
}
