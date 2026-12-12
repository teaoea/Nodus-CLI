#!/usr/bin/env python3
"""Build Linux CLI and package the existing Core binary and licenses."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def validate_core_resources(root, arch):
    """Verify Core and license texts against the manifest before distribution."""
    resources = root / 'core' / '1.0.0'
    manifest = json.loads((resources / 'manifest.json').read_text())
    name = 'nodus-core-linux-' + arch + '-gnu'
    for filename in [name, 'LICENSE']:
        source = resources / filename
        if source.is_symlink() or not source.is_file():
            raise ValueError('Core resource is not a regular file: ' + filename)
        if hashlib.sha256(source.read_bytes()).hexdigest() != manifest['files'][filename]['sha256']:
            raise ValueError('Core resource differs from manifest: ' + filename)
    components = manifest['files'][name].get('third_party_components')
    inventory = manifest.get('third_party')
    if not isinstance(inventory, dict) or not isinstance(components, list) or not components:
        raise ValueError('Missing third-party license manifest for Core')
    if len(set(components)) != len(components):
        raise ValueError('Duplicate Core component records')
    if (root / 'licence').is_symlink():
        raise ValueError('licence must be a real directory')
    for identity in components:
        component = inventory.get(identity)
        if not isinstance(component, dict) or identity != component.get('name', '') + '@' + component.get('version', ''):
            raise ValueError('Missing or mismatched Core component license record: ' + identity)
        files = component.get('files')
        if not isinstance(files, dict) or not files:
            raise ValueError('Missing Core component license text: ' + identity)
        for filename, expected in files.items():
            relative = Path(filename)
            prefix = ('licence', component['name'] + '-' + component['version'])
            if relative.is_absolute() or '..' in relative.parts or relative.parts[:2] != prefix:
                raise ValueError('Core license path outside the allowed directory: ' + filename)
            source = root / relative
            if source.is_symlink() or not source.is_file() or not source.resolve().is_relative_to((root / 'licence').resolve()):
                raise ValueError('Missing or invalid Core license path: ' + filename)
            if hashlib.sha256(source.read_bytes()).hexdigest() != expected:
                raise ValueError('Core license text differs from manifest: ' + filename)
    return resources, manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', required=True, choices=['arm64', 'x86_64'])
    parser.add_argument('--output', type=Path)
    parser.add_argument('--check-resources', action='store_true', help='Check Core assets and licenses without building')
    args = parser.parse_args()
    try:
        resources, manifest = validate_core_resources(ROOT, args.arch)
    except (ValueError, KeyError, OSError, TypeError) as error:
        parser.error(str(error))
    if args.check_resources:
        print('Core assets and licenses verified for this architecture')
        return
    if args.output is None:
        parser.error('Packaging requires --output')
    output = args.output.absolute()
    if output.exists() or output.is_symlink():
        parser.error('Output directory already exists. Refusing to overwrite it.')
    target = {'arm64': 'aarch64', 'x86_64': 'x86_64'}[args.arch] + '-unknown-linux-gnu'
    metadata = json.loads(subprocess.check_output([
        'cargo', 'metadata', '--locked', '--offline', '--format-version', '1',
        '--filter-platform', target], cwd=ROOT, text=True))
    if any(p['source'] is None and p['name'] != 'nodus-cli' for p in metadata['packages']):
        parser.error('CLI dependencies include unexpected local source projects. Packaging aborted.')
    version = next(p['version'] for p in metadata['packages'] if p['name'] == 'nodus-cli')
    name = 'nodus-core-linux-' + args.arch + '-gnu'
    # 构建过程仅接触 CLI 和 registry 依赖，不查找或编译私有 Core 项目。
    with tempfile.TemporaryDirectory(prefix='nodus-cli-package-') as temporary:
        temporary = Path(temporary)
        subprocess.run(['cargo', 'zigbuild', '--locked', '--offline', '--release',
                        '--bin', 'nodus', '--target', target + '.2.28',
                        '--target-dir', str(temporary / 'target')], cwd=ROOT, check=True)
        bundle = temporary / ('nodus-cli-' + version + '-linux-' + args.arch + '-gnu')
        bundle.mkdir()
        shutil.copy2(temporary / 'target' / target / 'release' / 'nodus', bundle / 'nodus')
        core = bundle / 'core' / '1.0.0'
        core.mkdir(parents=True)
        for filename in [name, 'LICENSE', 'manifest.json']:
            shutil.copy2(resources / filename, core / filename)
        (bundle / 'tools').mkdir()
        for filename in ['install.sh', 'uninstall.sh', 'tailnet.sh']:
            shutil.copy2(ROOT / 'tools' / filename, bundle / 'tools' / filename)
        for filename in ['LICENSE', 'LICESE.md', 'README.md', 'CLI.md']:
            shutil.copy2(ROOT / filename, bundle / filename)
        shutil.copytree(ROOT / 'licence', bundle / 'licence')
        # 复制后再次核对实际包内容，不能仅验证开发目录或 Core 自身 MIT 文件。
        validate_core_resources(bundle, args.arch)
        output.mkdir(parents=True, exist_ok=False)
        archive = output / (bundle.name + '.tar.gz')
        with tarfile.open(archive, 'w:gz') as tar:
            tar.add(bundle, arcname=bundle.name)
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        (output / 'SHA256SUMS').write_text(digest + '  ' + archive.name + '\n')
        print(archive)


if __name__ == '__main__':
    main()
