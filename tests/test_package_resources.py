"""随附 Core 许可门禁回归；只验证打包检查，不构建或复制私有项目。"""
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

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
            relative = 'notices/' + component + '-' + version + '/LICENSE'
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

    def test_license_path_cannot_escape_notices(self):
        self.manifest['third_party']['ring@0.17.14']['files'] = {'../LICENSE': 'untrusted'}
        self.save()
        with self.assertRaises(ValueError):
            package.validate_core_resources(self.root, 'arm64')


if __name__ == '__main__':
    unittest.main()
