"""Stage and verify a pinned Windows OpenOCD candidate without a physical probe."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import zipfile


HERE = Path(__file__).resolve().parent
DRIVER_FIXTURE = 'tests/fixtures/register-vfp-write-board.example.json'
RECIPE_FILES = ('build-windows.sh', 'windows.py', 'test.py', 'source.lock.json',
                'windows-dependencies.lock.json')
SOURCE_ARCHIVE = 'corresponding-source.zip'


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def read_json(path):
    return json.loads(path.read_text(encoding='utf-8'))


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + '\n', encoding='utf-8')


def checked(command, **kwargs):
    return subprocess.check_output(command, text=True, stderr=subprocess.STDOUT, **kwargs)


def manifest(directory):
    return {path.relative_to(directory).as_posix(): {'bytes': path.stat().st_size, 'sha256': digest(path)}
            for path in sorted(directory.rglob('*'))
            if path.is_file() and path != directory / 'PROVENANCE.json'}


def check_manifest(directory, expected):
    if manifest(directory) != expected:
        raise ValueError('Staged files changed, disappeared or were added after the build')


def dll_closure(directory, objdump, system_dlls):
    """Inspect every shipped PE before execution; never resolve DLLs from PATH."""
    binaries = [directory / 'openocd.exe'] + sorted(directory.glob('*.dll'))
    available = {path.name.lower() for path in binaries}
    dependencies = {}
    for binary in binaries:
        if 'file format pei-x86-64' not in checked([objdump, '-f', str(binary)]):
            raise ValueError(f'Not a Windows x64 PE: {binary.name}')
        imports = [name.lower() for name in re.findall(r'DLL Name:\s*(\S+)',
                   checked([objdump, '-p', str(binary)]))]
        missing = set(imports) - available - set(system_dlls)
        if missing:
            raise ValueError(f'Missing or unapproved dependency of {binary.name}: {sorted(missing)}')
        dependencies[binary.name] = imports
    return dependencies


def zip_directory(directory, archive):
    with zipfile.ZipFile(archive, 'w', zipfile.ZIP_DEFLATED) as bundle:
        for path in sorted(directory.rglob('*')):
            if path.is_file():
                bundle.write(path, path.relative_to(directory).as_posix())


def recipe_manifest(lock):
    # Match the LF files in Git even if an older Windows checkout predates .gitattributes.
    for name in RECIPE_FILES:
        if b'\r\n' in (HERE / name).read_bytes():
            raise ValueError(f'Restore LF line endings before packaging the build recipe: {name}')
    return {name: digest(HERE / name) for name in (*RECIPE_FILES, lock['patch'])}


def check_source_archive(archive, lock):
    with zipfile.ZipFile(archive) as bundle:
        members = set(bundle.namelist())
        if len(members) != len(bundle.infolist()) or bundle.testzip() is not None:
            raise ValueError('Corresponding source ZIP is damaged or has duplicate entries')
        for name, expected in lock['patched_sources_sha256'].items():
            data = bundle.read('openocd-source/' + name)
            if hashlib.sha256(data).hexdigest() != expected:
                raise ValueError(f'Corresponding source ZIP contains a different adapter: {name}')
        patch = bundle.read('recipe/openocd-adapter/' + lock['patch'])
        if hashlib.sha256(patch).hexdigest() != lock['patch_sha256']:
            raise ValueError('Corresponding source ZIP contains a different patch')
        if DRIVER_FIXTURE not in bundle.namelist() or bundle.read(DRIVER_FIXTURE) != (HERE.parents[1] / DRIVER_FIXTURE).read_bytes():
            raise ValueError('Corresponding source ZIP lost the independent driver fixture')
        deps = read_json(HERE / 'windows-dependencies.lock.json')
        pins = [('openocd-source', lock['revision']),
                ('openocd-source/jimtcl', lock['jimtcl_revision']),
                ('openocd-source/src/jtag/drivers/libjaylink', deps['libjaylink']['revision']),
                ('hidapi-0.15.0', deps['hidapi']['revision'])]
        for prefix, revision in pins:
            # Detached shallow repositories often have empty refs directories.
            # Git refuses to recognize them if an archive silently omits refs.
            if prefix + '/.git/refs/' not in members:
                raise ValueError(f'Corresponding Git cache lost its refs directory: {prefix}')
            if bundle.read(prefix + '/.git/HEAD').decode('ascii').strip() != revision:
                raise ValueError(f'Corresponding Git cache lost its pinned identity: {prefix}')
        for name in RECIPE_FILES:
            entry = 'recipe/openocd-adapter/' + name
            if entry not in members or bundle.read(entry) != (HERE / name).read_bytes():
                raise ValueError(f'Corresponding source ZIP contains a different recipe: {name}')
        libusb = deps['libusb']
        entry = f"libusb-{libusb['version']}.tar.bz2"
        if entry not in members or hashlib.sha256(bundle.read(entry)).hexdigest() != libusb['sha256']:
            raise ValueError('Corresponding source ZIP contains a different libusb source archive')


def check_source_provenance(record, archive):
    lock = read_json(HERE / 'source.lock.json')
    deps = read_json(HERE / 'windows-dependencies.lock.json')
    if record['source_revision'] != lock['revision'] or record['patch_sha256'] != lock['patch_sha256']:
        raise ValueError('Candidate does not correspond to the current source lock')
    if record['jimtcl_revision'] != lock['jimtcl_revision'] or record['dependency_sources'] != deps:
        raise ValueError('Candidate does not correspond to the current dependency lock')
    for field in ('protocol', 'banked_protocol', 'vfp_protocol', 'vfp_write_protocol', 'vfp_control_write_protocol',
                  'timer_protocol', 'pmu_protocol', 'gic_protocol', 'r52_core_protocol',
                  'r52_selector_protocol'):
        if record.get(field) != lock[field]:
            raise ValueError(f'Candidate does not correspond to the current {field}')
    if record.get('recipe_sha256') != recipe_manifest(lock):
        raise ValueError('Build recipe changed; regenerate the staged package')
    if record.get('driver_fixture_sha256') != {DRIVER_FIXTURE: digest(HERE.parents[1] / DRIVER_FIXTURE)}:
        raise ValueError('Independent driver fixture changed or was not included; restage the source package')
    if record.get('corresponding_source') != {'name': SOURCE_ARCHIVE, 'sha256': digest(archive)}:
        raise ValueError('Corresponding source package changed or disappeared')
    check_source_archive(archive, lock)


def check_jim_library(backend):
    # Reject old binaries even with a warm Windows network error cache.
    if b'//lib/jim' in backend.read_bytes().replace(b'\\', b'/').lower():
        raise ValueError('Embedded Jim Tcl library points to a UNC share')


def stage(args):
    root = args.root.resolve()
    source = root / 'source'
    install = root / 'install'
    lock = read_json(HERE / 'source.lock.json')
    deps = read_json(HERE / 'windows-dependencies.lock.json')
    for checkout, revision in [(source, lock['revision']), (source / 'jimtcl', lock['jimtcl_revision']),
                               (source / 'src/jtag/drivers/libjaylink', deps['libjaylink']['revision']),
                               (root / 'hidapi', deps['hidapi']['revision'])]:
        if checked(['git', '-C', str(checkout), 'rev-parse', 'HEAD']).strip() != revision:
            raise ValueError(f'Unexpected source revision: {checkout}')
    for name, expected in lock['patched_sources_sha256'].items():
        if digest(source / name) != expected:
            raise ValueError(f'Patched source changed: {name}')
    if digest(HERE / lock['patch']) != lock['patch_sha256']:
        raise ValueError('Adapter patch changed')
    archive = root / ('libusb-' + deps['libusb']['version'] + '.tar.bz2')
    if digest(archive) != deps['libusb']['sha256']:
        raise ValueError('libusb source archive changed')
    config = (root / 'build/config.h').read_text(encoding='utf-8')
    for define in deps['required_defines']:
        if not re.search(r'^#define ' + re.escape(define) + r' 1$', config, re.MULTILINE):
            raise ValueError(f'Required probe channel was not compiled: {define}')
    compiler = Path(shutil.which(args.cross + 'gcc') or '').resolve()
    copyright_root = compiler.parent.parent / 'share/doc'
    mingw_license = args.mingw_license or copyright_root / 'mingw-w64-common/copyright'
    gcc_license = args.gcc_license or copyright_root / 'gcc-mingw-w64-base/copyright'
    licenses = install / 'licenses'
    licenses.mkdir(exist_ok=True)
    notices = {
        'COPYING.OpenOCD': source / 'COPYING',
        'LICENSE.JimTcl': source / 'jimtcl/LICENSE',
        'LICENSE.Tcl': source / 'jimtcl/tcl.license.terms',
        'COPYING.LibJaylink': source / 'src/jtag/drivers/libjaylink/COPYING',
        'COPYING.LibUSB': root / ('libusb-' + deps['libusb']['version']) / 'COPYING',
        'LICENSE.HIDAPI': root / 'hidapi/LICENSE.txt',
        'LICENSE.HIDAPI.BSD': root / 'hidapi/LICENSE-bsd.txt',
        'LICENSE.HIDAPI.Original': root / 'hidapi/LICENSE-orig.txt',
        'LICENSE.HIDAPI.GPL3': root / 'hidapi/LICENSE-gpl3.txt',
        'COPYRIGHT.MinGW': mingw_license,
        'COPYRIGHT.GCC': gcc_license,
    }
    for name, original in notices.items():
        shutil.copyfile(original, licenses / name)
    profiles = install / 'config'
    profiles.mkdir(exist_ok=True)
    profile_source = HERE.parents[1] / 'tools' / 'openocd'
    for original in sorted(profile_source.rglob('*.cfg')):
        destination = profiles / original.relative_to(profile_source)
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(original, destination)
    backend = install / 'bin/openocd.exe'
    if args.preserve_binaries:
        if digest(backend) != lock['windows_candidate_sha256']:
            raise ValueError('Existing OpenOCD executable does not match the pinned Windows candidate')
    else:
        for binary in [backend] + list((install / 'bin').glob('*.dll')):
            subprocess.run([args.cross + 'strip', '--strip-unneeded', str(binary)], check=True)
    check_jim_library(backend)
    dependencies = dll_closure(install / 'bin', args.cross + 'objdump', deps['system_dlls'])
    sources_zip = root / SOURCE_ARCHIVE
    # Include complete checkouts with their local object databases, so cached
    # rebuilding remains possible without network or an external source offer.
    with zipfile.ZipFile(sources_zip, 'w', zipfile.ZIP_DEFLATED) as bundle:
        for checkout, prefix in [(source, 'openocd-source'), (root / 'hidapi', 'hidapi-0.15.0')]:
            for path in sorted(checkout.rglob('*')):
                relative = path.relative_to(checkout)
                parts = set(relative.parts)
                if parts & {'autom4te.cache', '.deps', '.libs'} or ('.git' in parts and parts & {'logs', 'hooks'}):
                    continue
                if path.is_file() or path.is_dir():
                    bundle.write(path, prefix + '/' + relative.as_posix())
        bundle.write(archive, archive.name)
        for path in sorted(HERE.rglob('*')):
            if path.is_file() and '__pycache__' not in path.parts:
                bundle.write(path, 'recipe/openocd-adapter/' + path.relative_to(HERE).as_posix())
        for original in sorted(profile_source.rglob('*.cfg')):
            bundle.write(original, 'recipe/config/' + original.relative_to(profile_source).as_posix())
        bundle.write(HERE.parents[1] / DRIVER_FIXTURE, DRIVER_FIXTURE)
    check_source_archive(sources_zip, lock)
    record = {
        'format': 1, 'target': deps['target'], 'board_tests_executed': False,
        'native_windows_verified': False, 'protocol': lock['protocol'],
        'banked_protocol': lock['banked_protocol'],
        'vfp_protocol': lock['vfp_protocol'],
        'vfp_write_protocol': lock['vfp_write_protocol'],
        'vfp_control_write_protocol': lock['vfp_control_write_protocol'],
        'timer_protocol': lock['timer_protocol'],
        'pmu_protocol': lock['pmu_protocol'],
        'gic_protocol': lock['gic_protocol'],
        'r52_core_protocol': lock['r52_core_protocol'],
        'r52_selector_protocol': lock['r52_selector_protocol'],
        'source_revision': lock['revision'], 'jimtcl_revision': lock['jimtcl_revision'],
        'patch_sha256': lock['patch_sha256'], 'dependency_sources': deps,
        'compiler_version': checked([str(compiler), '--version']).strip(),
        'compiler_sha256': digest(compiler), 'pe_dependencies': dependencies,
        'corresponding_source': {'name': sources_zip.name, 'sha256': digest(sources_zip)},
        'recipe_sha256': recipe_manifest(lock),
        'driver_fixture_sha256': {DRIVER_FIXTURE: digest(HERE.parents[1] / DRIVER_FIXTURE)},
        'files': manifest(install),
        'limitations': ['No physical probe, ARM instruction execution or board support was verified.'],
    }
    write_json(install / 'PROVENANCE.json', record)
    zip_directory(install, root / 'openocd-windows-x64-candidate.zip')
    print(json.dumps({'backend_sha256': digest(install / 'bin/openocd.exe'),
                      'dll_closure': dependencies, 'native_windows_verified': False}))


def verify(args):
    if os.name != 'nt':
        raise ValueError('Native verification must run from Windows Python')
    root = args.root.resolve()
    install = root / 'install'
    record = read_json(install / 'PROVENANCE.json')
    deps = read_json(HERE / 'windows-dependencies.lock.json')
    check_manifest(install, record['files'])
    check_source_provenance(record, root / SOURCE_ARCHIVE)
    dependencies = dll_closure(install / 'bin', args.objdump, deps['system_dlls'])
    if dependencies != record['pe_dependencies']:
        raise ValueError('Dependency imports changed')
    system_root = Path(os.environ['SystemRoot']) / 'System32'
    for name in {name for imports in dependencies.values() for name in imports} & set(deps['system_dlls']):
        if not (system_root / name).is_file():
            raise ValueError(f'Required Windows component missing: {name}')
    out = root / 'windows-tests'
    out.mkdir(exist_ok=True)
    backend = install / 'bin/openocd.exe'
    check_jim_library(backend)
    startup = checked([str(backend), '-c', 'puts "Jim paths: [llength $auto_path]"; shutdown'], timeout=10)
    if 'Jim paths: 0' not in startup.splitlines():
        raise ValueError(f'Unexpected embedded Jim package search path: {startup}')
    (out / 'jim-startup.log').write_text(startup, encoding='utf-8')
    subprocess.run([sys.executable, str(HERE / 'test.py'), '--source', str(root / 'source'),
                    '--out', str(out), '--cc', args.cc, '--openocd', str(backend)], check=True)
    # These commands finish during configuration, before implicit init. Do not
    # select/init a physical driver while inspecting its registration.
    listed = checked([str(backend), '-c', 'puts [adapter list]; shutdown'], timeout=30)
    adapters = re.findall(r'^(\S+)\s+\{', listed, re.MULTILINE)
    if not set(deps['required_adapters']) <= set(adapters):
        raise ValueError(f'Missing native probe drivers: {adapters}')
    (out / 'adapter-list.log').write_text(listed, encoding='utf-8')
    scripts = install / 'share/openocd/scripts'
    cases = {f'stm32f429-{probe}': ['-f', str(install / 'config/probes' / f'{probe}.cfg'),
                                  '-f', str(install / 'config/stm32f429.cfg')]
             for probe in ['cmsis-dap', 'jlink', 'stlink']}
    cases['cmsis-dap-both-backends'] = ['-c', 'adapter driver cmsis-dap; cmsis-dap backend hid; cmsis-dap backend usb_bulk']
    for name, configuration in cases.items():
        # Explicit init in a future profile is also rejected before access.
        output = checked([str(backend), '-s', str(scripts), '-c',
                          'rename init dt_real_init; proc init {args} {error "physical init prohibited"}',
                          *configuration, '-c', 'gdb port disabled; tcl port disabled; telnet port disabled; puts "PASS: offline profile"; shutdown'], timeout=30)
        if 'PASS: offline profile' not in output:
            raise ValueError(f'Offline profile did not finish: {name}')
        (out / (name + '.log')).write_text(output, encoding='utf-8')
    # Retain the machine-specific path only in the local test evidence.
    backend_test = read_json(out / 'report.json')
    if backend_test['backend_sha256'] != record['files']['bin/openocd.exe']['sha256']:
        raise ValueError('Tested OpenOCD executable differs from the staged manifest')
    if (backend_test.get('vfp_control_write_transaction_passed') is not True or
            backend_test.get('vfp_control_write_protocol') != record['vfp_control_write_protocol'] or
            backend_test.get('backend_commands_passed') is not True):
        raise ValueError('FPSCR control writer or native command verification is missing')
    backend_test['backend_path'] = backend.relative_to(install).as_posix()
    record.update(native_windows_verified=True, native_adapter_list=adapters,
                  native_profiles_verified=list(cases), native_backend_test=backend_test)
    write_json(install / 'PROVENANCE.json', record)
    zip_directory(install, root / 'openocd-windows-x64-candidate.zip')
    print(json.dumps({'native_windows_verified': True, 'board_tests_executed': False,
                      'backend_sha256': digest(backend), 'profiles': list(cases)}))


def record_runtime(args):
    root = args.root.resolve()
    install = root / 'install'
    record = read_json(install / 'PROVENANCE.json')
    if record['native_windows_verified'] is not True:
        raise ValueError('Runtime manifest requires a natively verified candidate')
    candidate_files = record['files']
    check_manifest(install, candidate_files)
    check_source_provenance(record, root / SOURCE_ARCHIVE)
    runtime = args.directory.resolve()
    runtime_files = manifest(runtime)
    required = {'COPYING.txt', 'PROVENANCE.txt'} | {
        name for name in candidate_files if name.startswith(('bin/', 'licenses/'))
    }
    if missing := required - runtime_files.keys():
        raise ValueError(f'Runtime files missing: {sorted(missing)}')
    for name, details in runtime_files.items():
        # The distribution supplies the full GPL text and its own notice.
        if name in ('COPYING.txt', 'PROVENANCE.txt'):
            continue
        candidate_name = 'share/openocd/' + name if name.startswith('scripts/') else name
        if candidate_files.get(candidate_name) != details:
            raise ValueError(f'Runtime file differs from the verified candidate: {name}')
    record['files'] = runtime_files
    write_json(runtime / 'PROVENANCE.json', record)
    print(json.dumps({'runtime_files': len(runtime_files), 'corresponding_source': record['corresponding_source']}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    staging = sub.add_parser('stage')
    staging.add_argument('--root', type=Path, required=True)
    staging.add_argument('--cross', default='x86_64-w64-mingw32-')
    staging.add_argument('--mingw-license', type=Path)
    staging.add_argument('--gcc-license', type=Path)
    staging.add_argument('--preserve-binaries', action='store_true',
                         help='Restage the already built, locked Windows candidate without stripping it')
    native = sub.add_parser('verify')
    native.add_argument('--root', type=Path, required=True)
    native.add_argument('--cc', default='gcc')
    native.add_argument('--objdump', default='objdump')
    runtime = sub.add_parser('record-runtime')
    runtime.add_argument('--root', type=Path, required=True)
    runtime.add_argument('--directory', type=Path, required=True)
    args = parser.parse_args()
    {'stage': stage, 'verify': verify, 'record-runtime': record_runtime}[args.command](args)


if __name__ == '__main__':
    main()
