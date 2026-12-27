#!/usr/bin/env python3
"""Offline W06 contract check with installed clients and an empty private home.

Never request authorization or supply a token. Do not print protocol payloads.
The browser suite separately exercises login using a disposable local client.
"""
import argparse
import json
import os
import selectors
import shutil
import subprocess
import tempfile
import time
from pathlib import Path


def server(program, root, env):
    arguments = [program, 'app-server', '--listen', 'stdio://',
                 '-c', 'cli_auth_credentials_store="file"']
    process = subprocess.Popen(arguments, cwd=root, env=env, bufsize=0,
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
    finally:
        selector.close()
        process.stdin.close()
        try:
            process.wait(3)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(5)
        process.stdout.close()


def check(root, program, agy):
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
    server(program, home, env)
    print(cli(program, '--version').strip(), 'schema, isolated profile and signed-out readback passed')
    if agy:
        commands = cli(agy, 'help').split('Available subcommands:')[-1]
        available = any(line.split()[:1] == ['login'] for line in commands.splitlines())
        print('agy', cli(agy, '--version').strip(), 'login subcommand listed:', available)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--codex', type=Path, default=shutil.which('codex'))
    parser.add_argument('--agy', type=Path, default=shutil.which('agy'))
    args = parser.parse_args()
    if not args.codex:
        parser.error('Use --codex to select an installed client.')
    with tempfile.TemporaryDirectory(prefix='ad-v03-contract-') as directory:
        check(Path(directory), args.codex.absolute(), args.agy.absolute() if args.agy else None)
