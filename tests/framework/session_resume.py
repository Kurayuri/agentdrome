"""A disposable TTY and a recording fake native program. No real client or login."""
import fcntl
import json
import os
from pathlib import Path
import pty
import subprocess
import sys
import tempfile
import unittest

from support import Host, http
from session_migration import BACKUP, CHILD, OTHER, PARENT, PROJECT, seed

FAKE = '''#!/usr/bin/python3
import json, os, pathlib, sys
out = {"home": os.environ["CODEX_HOME"], "args": sys.argv[1:],
       "project": os.getcwd(), "terminal":sys.stdin.isatty() and sys.stdout.isatty(),
       "extras": [key for key in os.environ if key.startswith(("AGENTDROME_", "OPENAI_", "CODEX_API_", "CODEX_ACCESS_", "ANTHROPIC_"))]}
with open(pathlib.Path.home()/"mock-launch.jsonl", "a") as f:
    print(json.dumps(out),file=f)
'''


@unittest.skipUnless(sys.platform.startswith('linux'), 'Linux terminal handoff')
class Resume(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        h = self.h = Host(tmp.name, 'session', 'standalone')
        self.addCleanup(h.stop)
        self.project = h.root / 'new project 中文'
        self.project.mkdir(mode=0o700)
        self.client = Path(h.env['AGENTDROME_CODEX_BIN'])
        self.client.write_text(FAKE)
        self.client.chmod(0o700)
        self.marker = h.root / 'mock-launch.jsonl'
        h.env.update(OPENAI_API_KEY='synthetic', ANTHROPIC_API_KEY='not-a-key',
                     CODEX_ACCESS_TOKEN='synthetic', OPENAI_BASE_URL='https://unused.invalid')
        seed(Path(h.env['CODEX_HOME']))
        archive = h.invoke('session_migration.backup', BACKUP, app='codex', apply=True)
        report = h.invoke('session_migration.restore', {
            'backup_id': archive['backup_id'],
            'projects':[{'from':PROJECT,'to':str(self.project)}],
            'providers':[{'from':'fixture','to':'mapped'}],
        }, app='codex', apply=True)
        self.restore = report['restore_id']
        self.directory = h.home / 'data/session-migration/restored' / self.restore / 'codex'
        self.args = ['session-resume','--restore-id',self.restore,'--session-id',CHILD]

    def preview(self):
        reply = self.h.json(*self.args)
        self.assertEqual(reply['status'],'preview')
        data = reply['result']
        self.assertFalse(data['started'] or data['turn_sent'])
        self.assertEqual(data['parent_id'],PARENT)
        self.assertEqual(data['provider'],'mapped')
        self.assertEqual(data['args'],['resume', CHILD])
        self.assertEqual(data['project'],str(self.project))
        self.assertEqual(data['codex_home'],str(self.directory))
        self.assertRegex(data['expect'],'^[0-9a-f]{64}$')
        self.assertNotIn('private-', json.dumps(data))
        return data['expect']

    def run_terminal(self, expect, fail=False):
        h = self.h
        master, slave = pty.openpty()
        try:
            command = [*h.command,*self.args,'--expect',expect,'--apply']
            result = subprocess.run(command,cwd=h.root,env=h.env,stdin=slave,stdout=slave,
                                    stderr=subprocess.PIPE,timeout=35,check=False)
        finally:
            os.close(slave)
            os.close(master)
        self.assertEqual(result.returncode == 0,not fail,result.stderr[:300])

    def test_interactive_resume_after_restart_no_prompt_or_default_keys(self):
        h = self.h
        approved = self.preview()
        self.assertFalse(self.marker.exists())
        h.start()
        self.assertEqual(approved,self.preview())
        h.stop()
        h.start()
        self.run_terminal(approved)
        self.assertEqual(json.loads(self.marker.read_text()), {
            'args':['resume',CHILD], 'home':str(self.directory),
            'project':str(self.project),'terminal':True,'extras':[]})
        audit = json.dumps(h.json('audit'))
        self.assertIn('session_migration.resume',audit)
        for private in (CHILD, str(self.project), self.restore, 'private-text', approved):
            self.assertNotIn(private,audit)

    def test_never_take_a_piped_turn_or_raw_arguments(self):
        h = self.h
        approved = self.preview()
        for extra in (['--apply'],['--expect',approved],['--node',h.id],
                      ['--apply','--expect',approved],['--','replay this']):
            h.run(*self.args,*extra,stdin='never run this',fail=True)
        for invalid in ('../bad', 'latest', '--help', OTHER, CHILD.upper()):
            h.run(*self.args[:-1], invalid,fail=True)
        h.run('session-resume','--restore-id','../unsafe','--session-id',CHILD,fail=True)
        self.run_terminal('0'*64,fail=True)
        self.assertFalse(self.marker.exists())

    def test_replaced_client_project_or_copy_and_interrupted_sessions(self):
        approved = self.preview()
        old = self.project.with_name('previous')
        self.project.rename(old)
        self.project.symlink_to(old, target_is_directory=True)
        self.run_terminal(approved,fail=True)
        self.project.unlink()
        self.project.mkdir(mode=0o700)
        self.run_terminal(approved,fail=True)
        new = self.preview()
        self.assertNotEqual(new, approved)
        self.client.write_text(FAKE+'\n# replaced\n')
        self.run_terminal(new,fail=True)
        new = self.preview()
        self.client.chmod(0o722)
        self.run_terminal(new,fail=True)
        if os.geteuid() != 0:
            self.client.chmod(0o601)
            self.h.run(*self.args,fail=True)
        self.assertFalse(self.marker.exists())

    def test_repository_configuration_and_thread_changes_require_review(self):
        approved = self.preview()
        config = self.directory / 'config.toml'
        config.write_text('# Local configuration\n')
        config.chmod(0o600)
        self.run_terminal(approved,fail=True)
        new = self.preview()
        self.assertNotEqual(approved,new)
        fd = os.open(self.directory,os.O_RDONLY|os.O_DIRECTORY)
        try:
            fcntl.flock(fd,fcntl.LOCK_EX)
            self.run_terminal(new,fail=True)
        finally:
            os.close(fd)
        self.assertNotIn('session_migration.resume',json.dumps(self.h.json('audit')))
        next(self.directory.rglob('*'+CHILD+'.jsonl')).write_text('{}\n')
        self.run_terminal(new,fail=True)
        self.assertFalse(self.marker.exists())

    def test_browser_access_and_local_reading_consent_do_not_grant_migration(self):
        h = self.h.start()
        web = h.endpoint['web']
        code = h.json('reader','allow','--apply')['result']['access']
        for cap in ('list','backup','verify','restore','prepare','socket'):
            method = 'session_migration.'+cap
            self.assertEqual(http(h.base,'/api/v1/invoke',web,{'app':'codex','capability':method})[0],403)
            payload={'access':code,'capability':method,'input':{},'action':'invoke'}
            self.assertEqual(http(h.base,'/api/v1/library',web,payload)[0],403)
            h.invoke(method,{},app='codex',target='other',fail=True)
        approved=self.preview()
        h.json('plugin','disable','session-migration','--apply')
        self.run_terminal(approved,fail=True)
        self.assertFalse(self.marker.exists())


if __name__ == '__main__':
    unittest.main()
