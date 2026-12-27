#!/usr/bin/env python3
"""Offline W06/W07/W11 contracts with installed clients and an empty home.

Never request authorization or supply a token. Do not print protocol payloads.
The browser suite separately exercises login using a disposable local client.
"""
import argparse
import json
import os
import selectors
import re
import shutil
import subprocess
import tempfile
import time
from pathlib import Path


def fork_session(message, project):
    # The approved copy lives outside both the account home and the project.
    # Use a synthetic, self-contained v1-compatible rollout, never a login.
    parent = '019ab131-1819-71e0-8271-13d2e889b701'
    thread = '019ab131-1819-71e0-8271-13d2e889b702'
    source = project.parent / 'restored' / 'codex' / 'sessions'
    source.mkdir(mode=0o700, parents=True)
    path = source / f'rollout-2026-07-19T00-00-01-{thread}.jsonl'
    timestamp = '2026-07-19T00:00:01.000Z'
    metadata = dict(id=thread, forked_from_id=parent, cwd=str(project), timestamp=timestamp,
                    originator='codex_cli_rs', cli_version='0.177.4', source='cli', model_provider='openai')
    rows = [
        ('session_meta', metadata),
        ('response_item', {'type': 'message', 'role': 'user',
                           'content': [{'type': 'input_text', 'text': 'offline fixture'}]}),
        ('response_item', {'type': 'message', 'role': 'assistant',
                           'content': [{'type': 'output_text', 'text': 'offline reply'}]}),
    ]
    contents = ''.join(json.dumps(dict(timestamp=timestamp, type=kind, payload=data)) + '\n'
                       for kind, data in rows)
    path.write_text(contents)
    path.chmod(0o600)
    result = message('thread/fork', {
        'threadId': thread, 'path': str(path), 'excludeTurns': True, 'ephemeral': True,
        'sandbox': 'read-only', 'approvalPolicy': 'never', 'cwd': str(project), 'model': None,
    }, 6)
    branch = result['thread']
    assert branch['id'] and branch['id'] not in (thread, parent)
    assert branch.get('forkedFromId') == thread and branch['ephemeral'] is True
    assert not branch.get('turns') and path.read_text() == contents
    assert result['cwd'] == str(project) and result['modelProvider'] == 'openai'
    assert result['approvalPolicy'] == 'never' and result['sandbox']['type'] == 'readOnly'
    assert result['sandbox']['networkAccess'] is False
    print('Isolated external rollout forked into a new ephemeral branch without sending a turn')


def server(program, root, env, instances=False, sessions=False):
    arguments = [program, 'app-server', '--listen', 'stdio://',
                 '-c', 'cli_auth_credentials_store="file"']
    if instances:
        launch = Path(__file__).resolve().parents[3] / 'apps/agentdrome/src/management/instances/launch.rs'
        disabled = launch.read_text().split('const DISABLED: &[&str] = &[', 1)[1].split('];', 1)[0]
        flags = re.findall(r'"([a-z_]+)"', disabled)
        assert {'shell_tool', 'unified_exec', 'hooks'} <= set(flags)
        arguments.extend(['-c', 'approval_policy="never"', '-c', 'sandbox_mode="read-only"',
                          '-c', 'web_search="disabled"'])
        for flag in flags:
            arguments.extend(['--disable', flag])
    project = root.parent / 'workspace' if sessions else root
    if sessions:
        project.mkdir(mode=0o700)
    process = subprocess.Popen(arguments, cwd=project, env=env, bufsize=0,
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=subprocess.DEVNULL)
    stream = bytearray()
    selector = selectors.DefaultSelector()
    selector.register(process.stdout, selectors.EVENT_READ)

    def message(method, params=None, identifier=None):
        row = {'method': method}
        if params is not None:
            row['params'] = params
        if identifier is not None:
            row['id'] = identifier
        process.stdin.write(json.dumps(row).encode() + b'\n')
        if identifier is None:
            return
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            if b'\n' not in stream:
                if not selector.select(max(0, deadline - time.monotonic())):
                    break
                block = os.read(process.stdout.fileno(), 65536)
                assert block and len(stream) + len(block) < 1024 * 1024
                stream.extend(block)
                continue
            end = stream.index(b'\n')
            reply = json.loads(stream[:end])
            del stream[:end + 1]
            if reply.get('id') == identifier:
                assert 'result' in reply and 'error' not in reply, 'Client rejected contract check'
                return reply['result']
        raise AssertionError('Timed out reading client response')

    try:
        result = message('initialize', {'clientInfo': {'name': 'agentdrome', 'version': '0.3.0'},
                                        'capabilities': {'experimentalApi': True}}, 1)
        assert result['codexHome'] == str(root)
        message('initialized')
        for identifier in (3, 4):
            account = message('account/read', {'refreshToken': False}, identifier)
            assert account.get('account', False) is None
        assert not (root / 'auth.json').exists()
        if instances:
            config = message('config/read', {'cwd': str(project)}, 5)['config']
            for key, value in [('approval_policy', 'never'), ('sandbox_mode', 'read-only'),
                               ('web_search', 'disabled'), ('mcp_servers', {})]:
                assert config.get(key) == value, 'Unexpected policy for ' + key
            assert config.get('hooks') is None and config.get('notify') is None
            assert all(config['features'].get(flag) is False for flag in flags)
            print('Isolated instance policy, tool flags and stdio configuration passed')
        if sessions:
            fork_session(message, project)
            assert not (root / 'auth.json').exists()
    finally:
        selector.close()
        process.stdin.close()
        try:
            process.wait(3)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(5)
        process.stdout.close()


def check(root, program, agy, instances, sessions=False):
    home = root / 'home'
    home.mkdir(mode=0o700)
    (root / 'tmp').mkdir(mode=0o700)
    env = {'HOME': str(home), 'CODEX_HOME': str(home), 'LANG': 'C.UTF-8',
           'PATH': '/usr/bin:/bin', 'TMPDIR': str(root / 'tmp')}

    def cli(binary, *args):
        return subprocess.run([binary, *args], cwd=home, env=env, timeout=15,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              check=True, text=True).stdout

    output = root / 'schema'
    output.mkdir(mode=0o700)
    cli(program, 'app-server', 'generate-json-schema', '--experimental', '--out', output)

    def schema(name):
        return json.loads((output / (name + '.json')).read_text())

    assert 'codexHome' in schema('v1/InitializeResponse')['properties']
    login = schema('v2/LoginAccountResponse')
    challenge = next(row for row in login['oneOf']
                     if 'chatgptDeviceCode' in row['properties']['type']['enum'])
    assert {'verificationUrl', 'loginId', 'userCode'} <= set(challenge['required'])
    readback = schema('v2/GetAccountResponse')
    assert {'workspaceRouting', 'userId', 'account', 'requiresOpenaiAuth'} <= set(readback['properties'])
    assert 'chatgptAccountId' in json.dumps(readback)
    assert 'loginId' in schema('v2/CancelLoginAccountParams')['properties']
    if sessions:
        fork = schema('v2/ThreadForkParams')
        assert {'path', 'threadId', 'excludeTurns', 'ephemeral'} <= set(fork['properties'])
        response = schema('v2/ThreadForkResponse')
        assert 'forkedFromId' in response['definitions']['Thread']['properties']
    server(program, home, env, instances or sessions, sessions)
    print(cli(program, '--version').strip(), 'schema, isolated profile and signed-out readback passed')
    if agy:
        commands = cli(agy, 'help').split('Available subcommands:')[-1]
        available = any(line.split()[:1] == ['login'] for line in commands.splitlines())
        print('agy', cli(agy, '--version').strip(), 'login subcommand listed:', available)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--instances', action='store_true')
    parser.add_argument('--sessions', action='store_true',
                        help='Verify an offline, read-only fork of a synthetic external rollout')
    parser.add_argument('--codex', type=Path, default=shutil.which('codex'))
    parser.add_argument('--agy', type=Path, default=shutil.which('agy'))
    args = parser.parse_args()
    if not args.codex:
        parser.error('Use --codex to select an installed client.')
    with tempfile.TemporaryDirectory(prefix='ad-v03-contract-') as directory:
        check(Path(directory), args.codex.absolute(), args.agy.absolute() if args.agy else None,
              args.instances, args.sessions)
