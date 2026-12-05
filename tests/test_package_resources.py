"""随附 Core 许可门禁回归；只验证打包检查，不构建或复制私有项目。"""
import hashlib
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import tarfile
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location('cli_package', Path(__file__).resolve().parents[1] / 'tools/package.py')
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)


class CoreLicenses(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='nodus-package-licenses-')
        self.root = Path(self.temporary.name)
        resources = self.root / 'core/1.0.0'
        resources.mkdir(parents=True)
        name = 'nodus-core-linux-arm64-gnu'
        (resources / name).write_bytes(b'test binary fixture')
        (resources / 'LICENSE').write_bytes(b'test core MIT fixture')
        self.manifest = {'files': {name: {'sha256': self.digest(resources / name), 'third_party_components': ['ring@0.17.14', 'rustls@0.23.44']}, 'LICENSE': {'sha256': self.digest(resources / 'LICENSE')}}, 'third_party': {}}
        for component, version in [('ring', '0.17.14'), ('rustls', '0.23.44')]:
            relative = 'licence/' + component + '-' + version + '/LICENSE'
            file = self.root / relative
            file.parent.mkdir(parents=True)
            file.write_text('test original fixture ' + component)
            self.manifest['third_party'][component + '@' + version] = {'name': component, 'version': version, 'files': {relative: self.digest(file)}}
        self.save()

    @staticmethod
    def digest(path):
        return hashlib.sha256(path.read_bytes()).hexdigest()

    def save(self):
        (self.root / 'core/1.0.0/manifest.json').write_text(json.dumps(self.manifest))

    def tearDown(self):
        self.temporary.cleanup()

    def test_complete_originals_pass(self):
        package.validate_core_resources(self.root, 'arm64')

    def test_missing_ring_or_rustls_original_blocks_distribution(self):
        for identity in ['ring@0.17.14', 'rustls@0.23.44']:
            with self.subTest(identity=identity):
                relative = next(iter(self.manifest['third_party'][identity]['files']))
                path = self.root / relative
                original = path.read_bytes()
                path.unlink()
                with self.assertRaises(ValueError):
                    package.validate_core_resources(self.root, 'arm64')
                path.write_bytes(original)

    def test_modified_original_blocks_distribution(self):
        relative = next(iter(self.manifest['third_party']['rustls@0.23.44']['files']))
        (self.root / relative).write_text('changed original')
        with self.assertRaises(ValueError):
            package.validate_core_resources(self.root, 'arm64')

    def test_omitted_component_record_blocks_distribution(self):
        del self.manifest['third_party']['ring@0.17.14']
        self.save()
        with self.assertRaises(ValueError):
            package.validate_core_resources(self.root, 'arm64')

    def test_license_path_cannot_escape_licence(self):
        self.manifest['third_party']['ring@0.17.14']['files'] = {'../LICENSE': 'untrusted'}
        self.save()
        with self.assertRaises(ValueError):
            package.validate_core_resources(self.root, 'arm64')

    def test_symlinked_license_root_or_file_is_rejected(self):
        # 内容与哈希均正确时，目录或原文链接仍不得绕过实际文件门禁。
        for path in [self.root / 'licence', self.root / 'licence/ring-0.17.14/LICENSE',
                     self.root / 'licence/ring-0.17.14']:
            with self.subTest(path=path.relative_to(self.root)):
                saved = self.root / 'saved-original'
                path.rename(saved)
                path.symlink_to(saved, target_is_directory=saved.is_dir())
                try:
                    with self.assertRaises(ValueError):
                        package.validate_core_resources(self.root, 'arm64')
                finally:
                    path.unlink()
                    saved.rename(path)

    def test_packaged_licenses_and_manifest_use_same_directory(self):
        # 只替换 Cargo 构建；真实打包入口完成复制、包内二次校验及归档。
        for name in ['tools/install.sh', 'tools/uninstall.sh', 'tools/tailnet.sh',
                     'LICENSE', 'LICESE.md', 'README.md', 'CLI.md']:
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('test packaging fixture')

        def build(command, **kwargs):
            target_dir = Path(command[command.index('--target-dir') + 1])
            binary = target_dir / 'aarch64-unknown-linux-gnu/release/nodus'
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b'test CLI binary fixture')

        output = self.root / 'output'
        metadata = {'packages': [{'source': None, 'name': 'nodus-cli', 'version': '1.0.0'}]}
        with mock.patch.object(package, 'ROOT', self.root), \
                mock.patch('sys.argv', ['package.py', '--arch', 'arm64', '--output', str(output)]), \
                mock.patch.object(package.subprocess, 'check_output', return_value=json.dumps(metadata)), \
                mock.patch.object(package.subprocess, 'run', side_effect=build), \
                contextlib.redirect_stdout(io.StringIO()):
            package.main()
        archive = output / 'nodus-cli-1.0.0-linux-arm64-gnu.tar.gz'
        expected = self.digest(archive) + '  ' + archive.name + '\n'
        self.assertEqual((output / 'SHA256SUMS').read_text(), expected)
        with tarfile.open(archive) as tar:
            members = {m.name: m for m in tar.getmembers()}
            bundle = 'nodus-cli-1.0.0-linux-arm64-gnu/'
            self.assertFalse(any(name.startswith(bundle + 'notices/') for name in members))
            manifest = json.load(tar.extractfile(bundle + 'core/1.0.0/manifest.json'))
            self.assertEqual(manifest, self.manifest)
            for component in manifest['third_party'].values():
                for relative, digest in component['files'].items():
                    self.assertTrue(relative.startswith('licence/'))
                    self.assertEqual(hashlib.sha256(tar.extractfile(bundle + relative).read()).hexdigest(), digest)


if __name__ == '__main__':
    unittest.main()
