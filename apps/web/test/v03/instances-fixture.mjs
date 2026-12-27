// A real, disposable executable. The same synthetic account is authorized
// through W06. Workload arguments, cwd and OS exit status remain observable.
import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { button } from './identity-fixture.mjs'
import { management, review } from './pairing-fixture.mjs'

const indent = (snippet, width) => snippet.split('\n').map(line => ' '.repeat(width) + line).join('\n')

export function clientScript({ setup = '', turn = '' } = {}) {
  return `
if 'shell_tool' in args:
    cwd = Path.cwd()
    assert args[args.index('app-server')+1:args.index('app-server')+3] == ['--listen', 'stdio://']
    assert not os.getenv('OPENAI_API_KEY') and Path.home() == home
    assert not os.getenv('AGENTDROME_HOME') and not os.getenv('AGENTDROME_CODEX_HOME')
    assert cwd.is_dir() and cwd != home and not cwd.is_symlink()
    flags = {args[i+1]:False for i,arg in enumerate(args) if arg == '--disable'}
    for flag in ('shell_tool','unified_exec','shell_snapshot','hooks','plugins','apps','code_mode'):
        assert flags.get(flag) == False
    config = {'features':flags, 'mcp_servers':{}, 'sandbox_mode':'read-only',
              'web_search':'disabled', 'approval_policy':'never'}
    for key in ('sandbox_mode','web_search','approval_policy'):
        assert key+'='+json.dumps(config[key]) in args
    provider = 'openai'
    model = next((json.loads(s.split('=',1)[1]) for s in args if s.startswith('model=')), 'demo')
${indent(setup, 4)}
    if provider == 'openai':
        assert home.parent == root / 'state/data/codex' and (home / 'auth.json').is_file()
    config.update({'model_provider':provider,'model':model})
    thread = str(uuid.uuid4())
    def note(event, **fields):
        with (root / 'instance-observations').open('a') as stream:
            print(json.dumps(dict(event=event, pid=os.getpid(), cwd=str(cwd),
                                  home=str(home), model=model, provider=provider, **fields)),file=stream)
    def emit(data):
        print(json.dumps(data), flush=True)
    note('spawn')
    print('private-instance-diagnostic',file=sys.stderr,flush=True)
    for line in sys.stdin:
        row = json.loads(line)
        method = row['method']
        params = row.get('params',{})
        note(method, **({'path':params['path']} if method == 'thread/fork' else {}))
        if method == 'initialize':
            result = {'codexHome':str(home),'userAgent':'private-instance-diagnostic'}
        elif method == 'initialized':
            continue
        elif method == 'config/read':
            assert Path(params['cwd']) == cwd
            result = {'config':config}
        elif method in ('thread/start','thread/fork'):
            if method == 'thread/fork':
                restored = Path(params['path'])
                assert params['excludeTurns'] and restored.is_file() and not restored.is_symlink()
                assert restored.is_relative_to(root / 'state/data/session-migration/restored')
                assert restored.name.endswith('-'+params['threadId']+'.jsonl')
            assert params['ephemeral'] and params['approvalPolicy'] == 'never'
            assert params['sandbox'] == 'read-only' and params['cwd'] == str(cwd)
            assert params.get('model') in (None,model)
            result = {'thread':{'id':thread,'forkedFromId':params.get('threadId'),'ephemeral':True}, 'model':model,
                      'modelProvider':provider,'approvalPolicy':'never','cwd':str(cwd),
                      'sandbox':{'type':'readOnly','networkAccess':False}}
        elif method == 'turn/start':
            assert params['threadId'] == thread and params['approvalPolicy'] == 'never'
            assert params['sandboxPolicy'] == {'type':'readOnly','networkAccess':False}
            assert len(params['input']) == 1 and params['input'][0]['type'] == 'text'
            text = params['input'][0]['text']
            answer = '模拟回复：' + text
            turn_id = str(uuid.uuid4())
            emit({'id':row['id'],'result':{'turn':{'id':turn_id,'status':'inProgress'}}})
${indent(turn, 12)}
            emit({'method':'item/completed','params':{'threadId':'other', 'turnId':turn_id,
                  'item':{'type':'agentMessage','text':'private-instance-diagnostic'}}})
            emit({'method':'item/completed','params':{'threadId':thread,'turnId':turn_id,
                  'item':{'type':'agentMessage','text':answer}}})
            emit({'method':'turn/completed','params':{'threadId':thread,
                  'turn':{'id':turn_id,'status':'completed'}}})
            continue
        else:
            raise AssertionError(method)
        emit({'id':row['id'],'result':result})
    note('exit')
    sys.exit(0)
`
}

export const instanceClient = clientScript()
export const instance = (page, name) => management(page).getByRole('article', { name, exact: true })
export const observations = host => {
  const file = join(host.home, 'instance-observations')
  return existsSync(file) ? readFileSync(file, 'utf8').trim().split('\n').map(row => JSON.parse(row)) : []
}

export async function openInstances(page) {
  await page.bringToFront()
  if (!await management(page).isVisible()) await button(page, '管理中心').click()
  await button(management(page), '受管实例').click()
  await management(page).getByRole('region', { name: '受管实例', exact: true }).waitFor()
}

export async function createInstance(page, name, { model = 'demo', mode = 'interactive', workspace = 'default' } = {}) {
  await openInstances(page)
  const panel = management(page)
  await panel.getByLabel('实例名称', { exact: true }).fill(name)
  await panel.getByRole('combobox', { name: '运行方式', exact: true }).selectOption(mode)
  await panel.getByRole('combobox', { name: '工作目录', exact: true }).selectOption(workspace)
  await panel.getByLabel('实例模型', { exact: true }).fill(model)
  await button(panel, '创建实例').click()
  await review(page, { expected: [name, workspace === 'default' ? '默认' : workspace, 'instances.manage'] })
  await instance(page, name).waitFor()
}

export async function startInstance(page, name, { cancel = false } = {}) {
  await button(instance(page, name), '启动').click()
  await review(page, { cancel, expected: [name, 'instances.control'] })
  if (!cancel) await button(instance(page, name), '停止').waitFor()
}

export async function connectInstance(page, name) {
  const row = instance(page, name)
  await row.getByRole('button', { name: /^(连接输出|验证后连接|查看输出)$/ }).click()
  await row.getByRole('log').waitFor()
  assert(!(await row.innerText()).includes('private-instance-diagnostic'))
}

export async function sendText(page, name, text, { cancel = false } = {}) {
  const row = instance(page, name)
  await row.getByRole('textbox', { name: '发送给客户端的文字', exact: true }).fill(text)
  await button(row, '预演发送').click()
  await review(page, { cancel, expected: [name, 'instances.interact'], privateText: text })
}

export async function stopInstance(page, name) {
  const row = instance(page, name)
  await button(row, '停止').click()
  await review(page, { expected: [name, 'instances.control'] })
  await button(row, '启动').waitFor()
}
