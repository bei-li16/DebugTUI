"""Replay the locked OpenOCD C models offline with a native C11 compiler.

    python -I -B scripts/test-openocd-r52plus-replay.py --cc gcc

Use the eight complete transaction headers and the halted-context helper
directly from the locked patch.
The test fixture supplies four opcode packers from the AArch32 encodings.
D16 storage-pair writes remain refusal-only. Test the separate FPSCR field
writer on both audited identities.
No OpenOCD binary, downloaded sources, hardware or ARM execution is involved.
"""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]
ADAPTER = ROOT / 'third_party/openocd-adapter'
FIXTURES = ROOT / 'tests/fixtures/openocd-r52plus'
PATCH = '0001-debugtui-armv8-register-adapter.patch'

# The lock covers the production headers. Pin the independent, LF-encoded C
# inputs too, so changed assertions or new models require review before replay.
MODELS = {
    'mrrc': 'e478851e9e0e60a8bed90469899db8e89e0cd0a70c5c4e6f5a7b4cd1184f8bed',
    'banked': 'f201dd5fd50745bb4728f6b2f55a305846c2e64fba046a5487d19b866642fe2c',
    'vfp': '0c2863e04d862c5b34c42706ddeaf57792307b2a53ab7c954cbed50b79cb98ba',
    'vfp-write': 'abd60c462be0fb4c8243a47623018282dea4a590a6f38faca3d54a2dbbb29c9b',
    'timer': '5605a7b1f1bee15f14e50a14ff94648739bc8556c503101e2e88d075ed8581ae',
    'pmu': '25b36f1a93d733e6d21fdb3586e4f9a536e7160cee6f2b3a5b5e475e063c0411',
    'gic': 'c4b9a32408d3cd8e681c94d0381eeb3c1b223188b37d2db896c76e41079e0b5a',
    'r52': '2cf3dd547c136dddb3229ddce25dd217ee6d0b391bcaf6afbf25246bffc1bb6c',
    'r52-selector': '52da9f234fe1c0c9cd660b23270a8d8fef0e44994b7d680a2fc9d01f398b4d97',
}


def verify(name, data, expected):
    if sha256(data).hexdigest() != expected:
        raise ValueError(f'SHA-256 mismatch for {name}')


def locked_headers():
    lock = json.loads((ADAPTER / 'source.lock.json').read_bytes())
    if lock['patch'] != PATCH:
        raise ValueError('Unexpected adapter patch')
    patch = (ADAPTER / PATCH).read_bytes()
    verify(PATCH, patch, lock['patch_sha256'])
    hashes = lock['patched_sources_sha256']
    # Accept only entire new-file hunks. Never apply the diff to a checkout.
    hunk = re.compile(rb'^--- /dev/null\n\+\+\+ b/src/target/(armv8_debugtui\w*\.h)\n'
                      rb'@@ -0,0 \+1,(\d+) @@\n((?:\+[^\n]*\n)+)', re.MULTILINE)
    headers = {}
    for raw_name, count, additions in hunk.findall(patch):
        name = raw_name.decode('ascii')
        if name in headers or additions.count(b'\n') != int(count):
            raise ValueError(f'Invalid new-file hunk for {name}')
        data = re.sub(rb'^\+', b'', additions, flags=re.MULTILINE)
        verify(name, data, hashes[f'src/target/{name}'])
        headers[name] = data
    expected = {path for path in hashes if path.startswith('src/target/armv8_debugtui')}
    if len(headers) != 8 or {f'src/target/{name}' for name in headers} != expected:
        raise ValueError('Expected exactly the eight locked adapter headers')
    print(f"Verified {len(headers)} production headers from patch {lock['patch_sha256']}")
    # Extract only additions in the one complete helper. Link the real body
    # to the fake DPM, never a second implementation of the restore logic.
    helper = re.search(rb'^\+static int armv8r_finish_access\(.*?\n\+}\n',
                       patch, re.MULTILINE | re.DOTALL)
    if not helper or not all(line.startswith(b'+') for line in helper[0].splitlines()):
        raise ValueError('Expected the complete R52 scratch restore helper')
    headers['scratch.inc'] = re.sub(rb'^\+', b'', helper[0], flags=re.MULTILINE)
    return headers


def replay_fixture(model, variant, source):
    # Stage I/O hooks for both chips. Only the temporary model's fixture inputs
    # change for D16; never rewrite production headers or suite assertions.
    edits = [('.read_debug = read_debug', '.read_debug = replay_debug')]
    if model in ('r52-selector', 'vfp'):
        edits.append(('.execute = execute', '.execute = replay_execute'))
    if variant == 'D16':
        edits.append(('.midr = 0x411fd134,', '.midr = 0x410fd161,'))
        if model == 'r52-selector':
            # Match the default preview, but keep preflight 7 a wrong-chip case.
            edits += [('.expected_midr = 0x411fd134,', '.expected_midr = 0x410fd161,'),
                      ('f.expected_midr = 0x410fd161;', 'f.expected_midr = 0x411fd134;')]
        elif model == 'vfp':
            # Independent VMRS FPSID input, not computed from the MIDR receipt.
            edits.append(('case 0: f->gpr[0] = 0x41034025;', 'case 0: f->gpr[0] = 0x41034021;'))
    if variant == 'D16' and model == 'pmu':
        # Keep PMCR.N and control bits independent of the chip-specific IDCODE,
        # especially in the bad-count loop where a stale ID would mask a failure.
        edits += [('0x41132048, 0x00400e02, 3}', '0x41162048, 0x00400e02, 3}'),
                  ('f.proof[3] = 0x41130000 | (count << 11)', 'f.proof[3] = 0x41160000 | (count << 11)'),
                  ('f.proof[3] = 0x41132000 | (control & 1)', 'f.proof[3] = 0x41162000 | (control & 1)')]
    for old, new in edits:
        if source.count(old) != 1:
            raise ValueError(f'{model} needs exactly one fixture site for {old!r}')
        source = source.replace(old, new, 1)
    return source


def run(cc, work, model, variant, source):
    print(f'[{model} / {variant}]', flush=True)
    (work / 'model.c').write_bytes(source)
    args = [cc, '-std=c11', '-Wall', '-Wextra', '-Werror', '-UNDEBUG']
    if model in ('mrrc', 'scratch'):
        args += ['model.c']
    else:
        args += ['-DMODEL_' + model.upper().replace('-', '_'), f'-DREPLAY_{variant}', 'identity.c']
    exe = work / (f'{model}-{variant}' + ('.exe' if os.name == 'nt' else ''))
    env = dict(os.environ, TMPDIR=str(work), TEMP=str(work), TMP=str(work))
    subprocess.run([*args, '-o', str(exe)], cwd=work, env=env, check=True)
    subprocess.run([str(exe)], cwd=work, env=env, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--cc', default='gcc', help='Native GCC-compatible compiler')
    args = parser.parse_args()
    cc = shutil.which(args.cc)
    if not cc:
        parser.error(f'Compiler unavailable: {args.cc}')
    cc = os.path.abspath(cc)
    headers = locked_headers()
    tests = ADAPTER / 'tests'
    if {p.name for p in tests.glob('*-transfer.c')} != {f'{name}-transfer.c' for name in MODELS}:
        raise ValueError('Review changes to the adapter transfer suite list')
    sources = {}
    for name, digest in MODELS.items():
        path = tests / f'{name}-transfer.c'
        sources[name] = path.read_bytes()
        verify(path.name, sources[name], digest)

    with tempfile.TemporaryDirectory(prefix='openocd-r52plus-') as tmp:
        work = Path(tmp).resolve()
        for name, data in headers.items():
            (work / name).write_bytes(data)
        for name in ('arm_opcodes.h', 'identity.c'):
            shutil.copyfile(FIXTURES / name, work / name)
        run(cc, work, 'scratch', 'halted', (FIXTURES / 'scratch.c').read_bytes())
        for model, source in sources.items():
            if model == 'mrrc':
                run(cc, work, model, 'shared', source)
                continue
            for variant in ('D13', 'D16'):
                staged = replay_fixture(model, variant, source.decode('utf-8'))
                run(cc, work, model, variant, staged.encode('utf-8'))
    print('PASS: halted R52 scratch restore, 8 D13 baselines, 8 R52+ replays (7 read/selector suites + FPSCR controls and pair-write refusals) '
          'and 1 shared MRRC/MRC/MCR suite (no MIDR).')
    print('Test-only opcode packers. board_tests_executed=false')


if __name__ == '__main__':
    main()
