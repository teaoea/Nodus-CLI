#!/usr/bin/env python3
"""在开发机独立构建 Linux CLI，将已有 Core 二进制与许可一并打包。"""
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
    """按固定资产清单核对 Core 与实际构建组件的原文，缺失或篡改即阻止分发。"""
    resources = root / 'core' / '1.0.0'
    manifest = json.loads((resources / 'manifest.json').read_text())
    name = 'nodus-core-linux-' + arch + '-gnu'
    for filename in [name, 'LICENSE']:
        source = resources / filename
        if source.is_symlink() or not source.is_file():
            raise ValueError('Core 资源不是普通文件：' + filename)
        if hashlib.sha256(source.read_bytes()).hexdigest() != manifest['files'][filename]['sha256']:
            raise ValueError('Core 资源与清单不一致：' + filename)
    components = manifest['files'][name].get('third_party_components')
    inventory = manifest.get('third_party')
    if not isinstance(inventory, dict) or not isinstance(components, list) or not components:
        raise ValueError('缺少随附 Core 的第三方许可清单')
    if len(set(components)) != len(components):
        raise ValueError('Core 第三方组件清单重复')
    if (root / 'licence').is_symlink():
        raise ValueError('licence 必须为实际目录')
    for identity in components:
        component = inventory.get(identity)
        if not isinstance(component, dict) or identity != component.get('name', '') + '@' + component.get('version', ''):
            raise ValueError('Core 组件许可记录缺失或版本不一致：' + identity)
        files = component.get('files')
        if not isinstance(files, dict) or not files:
            raise ValueError('Core 组件缺少许可原文：' + identity)
        for filename, expected in files.items():
            relative = Path(filename)
            prefix = ('licence', component['name'] + '-' + component['version'])
            if relative.is_absolute() or '..' in relative.parts or relative.parts[:2] != prefix:
                raise ValueError('Core 许可路径越界：' + filename)
            source = root / relative
            if source.is_symlink() or not source.is_file() or not source.resolve().is_relative_to((root / 'licence').resolve()):
                raise ValueError('Core 许可原文缺失或路径无效：' + filename)
            if hashlib.sha256(source.read_bytes()).hexdigest() != expected:
                raise ValueError('Core 许可原文与清单不一致：' + filename)
    return resources, manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', required=True, choices=['arm64', 'x86_64'])
    parser.add_argument('--output', type=Path)
    parser.add_argument('--check-resources', action='store_true', help='只核对 Core 资产及随附第三方许可，不构建')
    args = parser.parse_args()
    try:
        resources, manifest = validate_core_resources(ROOT, args.arch)
    except (ValueError, KeyError, OSError, TypeError) as error:
        parser.error(str(error))
    if args.check_resources:
        print('Core 资产与该架构的全部随附许可校验通过')
        return
    if args.output is None:
        parser.error('构建发布包需要 --output')
    output = args.output.absolute()
    if output.exists() or output.is_symlink():
        parser.error('交付目录已经存在，禁止覆盖')
    target = {'arm64': 'aarch64', 'x86_64': 'x86_64'}[args.arch] + '-unknown-linux-gnu'
    metadata = json.loads(subprocess.check_output([
        'cargo', 'metadata', '--locked', '--offline', '--format-version', '1',
        '--filter-platform', target], cwd=ROOT, text=True))
    if any(p['source'] is None and p['name'] != 'nodus-cli' for p in metadata['packages']):
        parser.error('CLI 依赖图包含额外源码项目，拒绝打包')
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
