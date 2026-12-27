// A disposable installation of two synthetic official clients. Only the
// client writes simulated login material. All catalog, permission, account
// and selection changes are made through the visible management console.
import assert from 'node:assert/strict'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { button } from './identity-fixture.mjs'
import { closeManagement, management, review } from './pairing-fixture.mjs'

const deviceUrl = 'https://auth.openai.com/codex/device'

export function mode(host, value) {
  writeFileSync(join(host.home, 'login-mode'), value, { mode: 0o600 })
}

export function calls(host) {
  const path = join(host.home, 'login-calls')
  return existsSync(path) ? readFileSync(path, 'utf8').trim().split('\n') : []
}

export function installLogins(host, { codexFallback = '' } = {}) {
  assert.equal(host.state, join(host.home, 'state'))
  mode(host, 'hold')
  writeFileSync(join(host.home, 'codex'), `#!/usr/bin/python3
import json, os, pathlib, sys, time
from pathlib import Path
import select, uuid
root = Path(__file__).resolve().parent
home = Path(os.environ.get('CODEX_HOME', '.')).resolve()
args = sys.argv[1:]
${codexFallback}
if args != ['app-server', '--listen', 'stdio://', '-c', 'cli_auth_credentials_store="file"']:
    sys.exit(2)
assert home.parent == root / 'state/data/codex' and home.name.startswith('account-')
assert Path.cwd() == home == Path.home() and not os.environ.get('OPENAI_API_KEY')
assert not home.stat().st_mode & 0o077

def mode():
    return (root / 'login-mode').read_text()

def emit(data):
    print(json.dumps(data), flush=True)

def note(method):
    with (root / 'login-calls').open('a') as stream:
        print(method, file=stream)

login = str(uuid.uuid4())
workspace = 'private-fixture-workspace-' + home.name
user = 'private-fixture-user-' + home.name
active = False
# Read bytes directly so a pipelined initialized + login/start never gets
# stuck in a text wrapper while the fixture waits for the user to authorize.
incoming = bytearray()
while True:
    if active and mode() in ('complete', 'expired', 'mismatch'):
        success = mode() != 'expired'
        if success:
            auth = home / 'auth.json'
            with auth.open('x') as f:
                os.chmod(auth, 0o600)
                json.dump({'auth_mode':'chatgpt','tokens':{'account_id':workspace,'access_token':'private-fixture-token'}}, f)
        emit({'method':'account/login/completed','params':{'loginId':login,'success':success,
            'error':None if success else 'device authorization expired private-fixture-error'}})
        active = False
    if not select.select([sys.stdin], [], [], 0.05)[0]:
        continue
    part = os.read(0, 65536)
    if not part:
        break
    incoming.extend(part)
    while 10 in incoming:
        line, _, incoming = incoming.partition(b'\\n')
        row = json.loads(line)
        method = row['method']
        note(method)
        if method == 'initialize':
            assert row['params']['capabilities']['experimentalApi'] == True
            result = {'codexHome':str(root if mode() == 'wrong-profile' else home)}
        elif method == 'initialized':
            continue
        elif method == 'account/login/start':
            assert row['params'] == {'type':'chatgptDeviceCode'}
            result = {'type':'chatgptDeviceCode','loginId':login,'userCode':'TEST-1234',
                'verificationUrl':'https://invalid.example/' if mode() == 'bad-url' else '${deviceUrl}'}
            active = True
        elif method == 'account/login/cancel':
            assert row['params'] == {'loginId':login}
            active = False
            result = {'status':'canceled'}
        elif method == 'account/read':
            assert row['params'] == {'refreshToken':False} and (home / 'auth.json').exists()
            result = {'requiresOpenaiAuth':True, 'account':{'type':'chatgpt','email':'private-fixture@invalid.example',
                'planType':'plus'},'userId':'different' if mode() == 'different-user' else user,
                'workspaceRouting':{'chatgptAccountId':'wrong' if mode() == 'mismatch' else workspace}}
        else:
            raise AssertionError(method)
        emit({'id':row['id'],'result':result})
`, { mode: 0o700 })
  writeFileSync(join(host.home, 'agy'), `#!/usr/bin/python3
from pathlib import Path
import sys
root = Path(__file__).resolve().parent
mode = (root / 'login-mode').read_text()
args = sys.argv[1:]
if args == ['help','login']:
    print('unknown subcommand' if mode == 'legacy' else 'login --status')
elif args == ['login','--status']:
    assert Path.home().parent == root / 'state/data/antigravity'
    print('private-fixture@invalid.example')
    sys.exit(0 if mode == 'agy-complete' else 1)
else:
    sys.exit(2)
`, { mode: 0o700 })
}

export const account = (page, label) => management(page).getByRole('article', { name: label, exact: true })

export async function openLogin(page) {
  await page.bringToFront()
  if (!await management(page).isVisible()) await button(page, '管理中心').click()
  await button(management(page), '官方登录').click()
  await management(page).getByRole('region', { name: '受管账号' }).waitFor()
}

export async function createLogin(page, label) {
  const panel = management(page)
  await panel.getByLabel('受管账号名称', { exact: true }).fill(label)
  await button(panel, '登记账号').click()
  await review(page, { expected: [label] })
  await account(page, label).waitFor()
}

export async function startDevice(page, label) {
  await account(page, label).getByRole('button', { name: /^(设备码登录|重新发起登录)$/ }).click()
  await review(page, { expected: [label], privateText: 'TEST-1234' })
  const panel = management(page)
  await panel.getByText('TEST-1234', { exact: true }).waitFor()
  const link = panel.getByRole('link', { name: '打开 OpenAI 授权页' })
  assert.equal(await link.getAttribute('href'), deviceUrl)
  assert.match(await link.getAttribute('rel'), /noreferrer/)
  // Never navigate to a real external login.
}

export async function chooseLogin(page, label) {
  await button(management(page), '核实并选择账号').click()
  await review(page, { expected: [label], privateText: 'TEST-1234' })
  await account(page, label).getByText(/当前选择/).waitFor()
}

export async function bindLogin(page, host, label) {
  await openLogin(page)
  await button(management(page), 'Codex').click()
  await createLogin(page, label)
  mode(host, 'hold')
  await startDevice(page, label)
  mode(host, 'complete')
  await chooseLogin(page, label)
  await closeManagement(page)
}
