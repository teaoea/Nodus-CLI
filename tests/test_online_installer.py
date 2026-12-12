"""在线入口的下载、校验和解包边界；替身包内安装器不操作主机服务。"""
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


@unittest.skipUnless(sys.platform == 'linux' and Path('/run/systemd/system').is_dir(), '需要 Linux/systemd 环境；不需要 root')
class OnlineInstaller(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='nodus-online-test-')
        self.root = Path(self.temporary.name)
        self.assets = self.root / 'assets'
        self.assets.mkdir()
        binaries = self.root / 'bin'
        binaries.mkdir()
        curl = binaries / 'curl'
        curl.write_text("#!/usr/bin/python3\nimport os,sys,shutil,urllib.parse\nfrom pathlib import Path\na=sys.argv[1:]\nif '--write-out' in a:\n print(os.environ.get('NODUS_TEST_LATEST','https://github.com/teaoea/Nodus-CLI/releases/tag/v1.0.0'),end='');sys.exit(0)\nout=Path(a[a.index('--output')+1]);name=urllib.parse.urlsplit(a[-1]).path.rsplit('/',1)[1]\nwith open(os.environ['NODUS_TEST_TRACE'],'a') as f:f.write(str(out)+'\\n')\nshutil.copyfile(Path(os.environ['NODUS_TEST_ASSETS'])/name,out)\n")
        curl.chmod(0o755)
        uname = binaries / 'uname'
        uname.write_text('#!/bin/bash\nif [[ $1 == -s ]]; then printf "%s\\n" "${NODUS_TEST_OS:-Linux}"; else printf "%s\\n" "${NODUS_TEST_ARCH:-x86_64}"; fi\n')
        uname.chmod(0o755)
        self.receipt = self.root / 'receipt.json'
        self.trace = self.root / 'trace'
        self.env = {**os.environ, 'PATH': str(binaries)+':'+os.environ['PATH'], 'NODUS_TEST_ASSETS': str(self.assets), 'NODUS_TEST_TRACE': str(self.trace), 'NODUS_TEST_RECEIPT': str(self.receipt), 'TMPDIR': str(self.root)}
        self.installed=self.root/'installed'
        self.installed.mkdir()
        self.script=self.root/'install-under-test.sh'
        source=(ROOT/'install.sh').read_text()
        self.assertEqual(source.count('installed_root=/usr/local/etc/nodus'),1)
        self.script.write_text(source.replace('installed_root=/usr/local/etc/nodus','installed_root='+str(self.installed)))
        self.build()

    def tearDown(self):
        self.temporary.cleanup()

    def build(self, arch='x86_64', malformed=None, version='1.0.0'):
        bundle = 'nodus-cli-'+version+'-linux-'+arch+'-gnu'
        self.archive = self.assets / (bundle+'.tar.gz')
        installer = "#!/bin/bash\npython3 - \"$@\" <<'INNER'\nimport os,sys,json\njson.dump({'args':sys.argv[1:],'cwd':os.getcwd()},open(os.environ['NODUS_TEST_RECEIPT'],'w'))\nINNER\nexit ${NODUS_TEST_EXIT:-0}\n"
        with tarfile.open(self.archive, 'w:gz') as tar:
            for relative, content in [('nodus', '#!/bin/bash\nexit 0\n'), ('tools/install.sh', installer)]:
                member = tarfile.TarInfo(bundle+'/'+relative)
                member.mode = 0o755
                if relative == 'tools/install.sh' and malformed == 'symlink':
                    member.type = tarfile.SYMTYPE
                    member.linkname = '/unexpected/script'
                    tar.addfile(member)
                else:
                    body=content.encode();member.size=len(body);tar.addfile(member,io.BytesIO(body))
            if malformed == 'traversal':
                member=tarfile.TarInfo('../outside');member.size=1;tar.addfile(member,io.BytesIO(b'x'))
        digest=hashlib.sha256(self.archive.read_bytes()).hexdigest()
        (self.assets/'SHA256SUMS').write_text(digest+'  '+self.archive.name+'\n')

    def run_script(self, *args, **env):
        result=subprocess.run(['bash',str(self.script),*args],cwd=self.root,env={**self.env,**env},capture_output=True,text=True,timeout=15)
        if self.trace.exists():
            for path in self.trace.read_text().splitlines():
                self.assertFalse(Path(path).parent.exists(), '临时工作目录未清理')
        return result

    def test_architecture_and_argument_handoff_preserve_caller_directory(self):
        for arch, machine in [('x86_64','amd64'),('arm64','aarch64')]:
            with self.subTest(machine=machine):
                self.build(arch)
                result=self.run_script('--version','v1.0.0','--memory-budget','256MiB','--join-config','private input.json','--qr-output','private output.svg',NODUS_TEST_ARCH=machine)
                self.assertEqual(result.returncode,0,result.stderr)
                body=json.loads(self.receipt.read_text())
                self.assertEqual(body['args'],['--memory-budget','256MiB','--join-config','private input.json','--qr-output','private output.svg'])
                self.assertEqual(body['cwd'],str(self.root))

    def test_bad_checksum_never_executes_installer(self):
        (self.assets/'SHA256SUMS').write_text('0'*64+'  '+self.archive.name+'\n')
        result=self.run_script();self.assertNotEqual(result.returncode,0);self.assertFalse(self.receipt.exists())

    def test_missing_or_duplicate_checksum_never_executes_installer(self):
        for body in ['0'*64+'  another-file\n',(self.assets/'SHA256SUMS').read_text()*2]:
            (self.assets/'SHA256SUMS').write_text(body)
            self.assertNotEqual(self.run_script().returncode,0)
            self.assertFalse(self.receipt.exists())

    def test_links_and_traversal_are_rejected_before_extraction(self):
        for malformed in ['symlink','traversal']:
            with self.subTest(malformed=malformed):
                self.build(malformed=malformed)
                self.assertNotEqual(self.run_script().returncode,0)
                self.assertFalse(self.receipt.exists())
                self.assertFalse((self.root/'outside').exists())

    def test_invalid_inputs_and_unsupported_platform_never_download(self):
        for args, env in [(('--version','../1.0.0'),{}),(('--version','v'),{}),(('--auth-key=private-test-secret',),{}),((),{'NODUS_TEST_ARCH':'riscv64'}),((),{'NODUS_TEST_OS':'Darwin'})]:
            result=self.run_script(*args,**env)
            self.assertNotEqual(result.returncode,0)
            self.assertNotIn('private-test-secret',result.stdout+result.stderr)
            self.assertFalse(self.trace.exists())

    def test_inner_failure_exit_code_is_preserved(self):
        self.assertEqual(self.run_script(NODUS_TEST_EXIT='17').returncode,17)

    def test_default_uses_latest_stable_and_rejects_a_dev_latest_target(self):
        self.assertEqual(self.run_script().returncode,0)
        self.receipt.unlink()
        result=self.run_script(NODUS_TEST_LATEST='https://github.com/teaoea/Nodus-CLI/releases/tag/v1.1.0-dev.1')
        self.assertNotEqual(result.returncode,0)
        self.assertFalse(self.receipt.exists())

    def test_explicit_dev_and_versioned_development_releases(self):
        self.build(version='1.1.0-dev.1')
        for version in ['dev','1.1.0-dev.1','v1.1.0-dev.1']:
            with self.subTest(version=version):
                self.assertEqual(self.run_script('--version',version).returncode,0)
        self.build(version='1.0.0')
        self.receipt.unlink()
        self.assertNotEqual(self.run_script('--version','dev').returncode,0)
        self.assertFalse(self.receipt.exists())

    def test_existing_initialization_with_missing_configuration_is_not_recreated(self):
        (self.installed/'nodus').write_text('installed binary marker')
        self.assertNotEqual(self.run_script().returncode,0)
        self.assertFalse(self.trace.exists())
        self.assertFalse((self.installed/'config.yaml').exists())

    def test_existing_service_delegates_custom_configuration_to_package(self):
        (self.installed/'nodus').write_text('installed binary marker')
        custom=self.installed/'custom.yaml'
        custom.write_text('user configuration sentinel')
        (self.installed/'nodus.service').write_text('ExecStart=nodus run --config '+str(custom))
        self.assertEqual(self.run_script().returncode,0)
        self.assertTrue(self.receipt.exists())
        self.assertFalse((self.installed/'config.yaml').exists())
        self.assertEqual(custom.read_text(),'user configuration sentinel')

    def test_existing_configuration_is_preserved_on_update(self):
        (self.installed/'nodus').write_text('installed binary marker')
        config=self.installed/'config.yaml';config.write_text('user configuration sentinel')
        self.assertEqual(self.run_script().returncode,0)
        self.assertEqual(config.read_text(),'user configuration sentinel')

    def test_empty_explicit_version_is_rejected_before_download(self):
        self.assertNotEqual(self.run_script('--version','').returncode,0)
        self.assertFalse(self.trace.exists())


if __name__ == '__main__':
    unittest.main()
