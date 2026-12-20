"""Verify a complete DebugTUI release against the current source and runtime."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import stat
import sys
import tarfile
import zipfile


ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'third_party/openocd-adapter'))
import windows


OPENOCD = 'tools/bin/openocd/'


def package_files(path):
    if path.suffix == '.zip':
        with zipfile.ZipFile(path) as archive:
            for entry in archive.infolist():
                if entry.is_dir():
                    continue
                if stat.S_ISLNK(entry.external_attr >> 16):
                    raise ValueError(f'Linked entry in {path.name}: {entry.filename}')
                with archive.open(entry) as file:
                    yield entry.filename, file
    else:
        with tarfile.open(path, 'r|gz') as archive:
            for entry in archive:
                if entry.isdir():
                    continue
                if not entry.isfile():
                    raise ValueError(f'Non-file entry in {path.name}: {entry.name}')
                with archive.extractfile(entry) as file:
                    yield entry.name, file


def check_package(path, provenance, expected_files, executable_path, executable_sha=None):
    prefix = 'package/' if path.suffix == '.tgz' else ''
    openocd_prefix = prefix + OPENOCD
    provenance_path = openocd_prefix + 'PROVENANCE.json'
    entries = set()
    runtime_files = {}
    for name, file in package_files(path):
        if name in entries:
            raise ValueError(f'Duplicate entry in {path.name}: {name}')
        entries.add(name)
        if name == provenance_path:
            if file.read() != provenance:
                raise ValueError(f'OpenOCD provenance differs in {path.name}')
        elif name.startswith(openocd_prefix):
            data = file.read()
            runtime_files[name.removeprefix(openocd_prefix)] = {
                'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest(),
            }
        elif name == executable_path and hashlib.sha256(file.read()).hexdigest() != executable_sha:
            raise ValueError(f'DebugTUI executable differs in {path.name}')
    if provenance_path not in entries or runtime_files != expected_files:
        raise ValueError(f'OpenOCD files do not match their manifest in {path.name}')
    if executable_path and executable_path not in entries:
        raise ValueError(f'DebugTUI executable missing in {path.name}')


def check_sums(path, expected):
    actual = {}
    for line in path.read_text(encoding='utf-8-sig').splitlines():
        match = re.fullmatch(r'([0-9a-fA-F]{64})\s+\*?([^/\\]+)', line)
        if not match or match[2] in actual:
            raise ValueError(f'Malformed or duplicate checksum in {path.name}: {line!r}')
        actual[match[2]] = match[1].lower()
    if actual != expected:
        mismatched = sorted(name for name in actual.keys() | expected.keys() if actual.get(name) != expected.get(name))
        raise ValueError(f'{path.name} does not match these assets: {", ".join(mismatched)}')


def verify(assets, finalize):
    version = windows.read_json(ROOT / 'package.json')['version']
    if not re.fullmatch(r'\d+\.\d+\.\d+([+-][0-9A-Za-z.-]+)?', version):
        raise ValueError('Invalid product version')
    direct = assets / f'debugtui-windows-x64-{version}.exe'
    portable = assets / f'debugtui-{version}-win-x64.zip'
    versioned = assets / f'debugtui-cli-{version}.tgz'
    stable = assets / 'debugtui-cli.tgz'
    tools = assets / 'debugtui-tools-arm-win-x64.zip'
    source = assets / windows.SOURCE_ARCHIVE
    report = assets / f'validation-{version}.json'

    manual = [assets / f'debugtui-usermanual-{version}.{ext}' for ext in ('pdf', 'tex')]
    files = [direct, portable, versioned, stable, source, report]
    if tools.exists():
        files.append(tools)
    if any(path.exists() for path in manual):
        files.extend(manual)
    hashes = {path.name: windows.digest(path) for path in files}
    if hashes[stable.name] != hashes[versioned.name]:
        raise ValueError('Stable and versioned npm archives differ')
    sums = assets / 'SHA256SUMS.txt'
    if not finalize:
        check_sums(sums, hashes)

    runtime = ROOT / OPENOCD
    provenance = (runtime / 'PROVENANCE.json').read_bytes()
    record = json.loads(provenance)
    if record.get('native_windows_verified') is not True:
        raise ValueError('OpenOCD release lacks native Windows verification')
    windows.check_manifest(runtime, record['files'])
    windows.check_source_provenance(record, source)
    backend = record['files']['bin/openocd.exe']['sha256']
    lock = windows.read_json(windows.HERE / 'source.lock.json')
    native = record['native_backend_test']
    if backend != lock['windows_candidate_sha256'] or backend != native['backend_sha256']:
        raise ValueError('Packaged OpenOCD differs from the locked or tested Windows executable')
    control = 'vfp_control_write_protocol'
    if control in lock and (native.get('vfp_control_write_transaction_passed') is not True or
                            native.get(control) != lock[control] or
                            not native.get('vfp_write_transaction_binary_sha256') or
                            native.get('vfp_control_write_transaction_binary_sha256') != native['vfp_write_transaction_binary_sha256']):
        raise ValueError('Packaged OpenOCD lacks matching FPSCR control proof')

    exe_sha = hashes[direct.name]
    check_package(portable, provenance, record['files'], 'debugtui.exe', exe_sha)
    check_package(versioned, provenance, record['files'], 'package/bin/debugtui.exe', exe_sha)
    if tools.exists():
        check_package(tools, provenance, record['files'], None)
    validation = windows.read_json(report)
    expected = {
        'version': version,
        'tag': f'v{version}',
        'binary_sha256': exe_sha,
        'openocd_sha256': record['files']['bin/openocd.exe']['sha256'],
        'openocd_patch_sha256': record['patch_sha256'],
        'openocd_source_sha256': hashes[source.name],
    }
    for field, value in expected.items():
        if validation.get(field) != value:
            raise ValueError(f'{report.name}: {field} does not correspond to the release assets')

    if finalize:
        release_manifest = assets / 'release-assets.json'
        metadata = windows.read_json(release_manifest)
        if metadata['version'] != version:
            raise ValueError('Packaging manifest version differs from the release assets')
        metadata.update(zip=str(portable), exe=str(direct), tgz=str(versioned), stableTgz=str(stable),
                        assets=[str(path) for path in files], sha256sums=str(sums))
        windows.write_json(release_manifest, metadata)
        sums.write_bytes(''.join(f'{value}  {name}\n' for name, value in hashes.items()).encode('utf-8'))
        check_sums(sums, hashes)
    print(json.dumps({'version': version, 'verified': len(hashes), 'openocd_files': len(record['files']),
                      'sha256': hashes}, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--assets', type=Path, required=True)
    parser.add_argument('--finalize', action='store_true',
                        help='Write the complete asset list and checksums after verifying the payloads')
    args = parser.parse_args()
    verify(args.assets.resolve(), args.finalize)


if __name__ == '__main__':
    main()
