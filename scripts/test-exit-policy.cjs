// Deterministic MI lifecycle regression; no hardware or runtime Node dependency.
const {spawnSync} = require('node:child_process');
const fs = require('node:fs'), path = require('node:path'), assert = require('node:assert/strict');
const root = path.dirname(__dirname);
const binary = path.resolve(process.argv[2] || path.join(root, 'target/release/debugtui.exe'));
const output = path.resolve(process.env.DEBUGTUI_TEST_ARTIFACT_ROOT || path.join(root, 'artifacts'), `exit-policy-${Date.now()}`);
fs.mkdirSync(output, {recursive: true});
process.env.DEBUGTUI_CONFIG_DIR = path.join(output, 'settings');
const q = s => JSON.stringify(s.replaceAll('\\', '/'));
const report = [];
function scenario(mode, policy, initial, failure = '', hook = false, close = 'disconnect', cores = []) {
  const name = [mode, policy, initial, failure, hook && 'hook', hook && close, cores.join('_')].filter(Boolean).join('-');
  const transcript = path.join(output, `${name}.mi.txt`);
  const config = path.join(output, `${name}.toml`);
  const marker = path.join(output, `${name}.exit.txt`);
  // A real GDB may need time after ^exit; the engine must not kill it early.
  const environment = `[gdb]
executable=${q(process.execPath)}
args=[${q(path.join(root, 'tests/mock-gdb.cjs'))}]
[gdb.env]
DEBUGTUI_TEST_REGISTERS='["pc","sp"]'
DEBUGTUI_TEST_TRANSCRIPT=${q(transcript)}
DEBUGTUI_TEST_PAUSE="missing"
DEBUGTUI_TEST_EXIT_FAILURE=${q(failure)}
DEBUGTUI_TEST_EXIT_MARKER=${q(marker)}
[service]
enabled=false
[target]
mode=${q(mode)}
endpoint="localhost:1234"
` + (hook ? `[actions]
resume_on_exit=["monitor tha_resume_on_exit ${cores.length ? '${core_id}' : '0'}"]
` : '');
  const session = `[session]\non_exit=${q(policy)}\n`;
  if (cores.length) {
    // Exercise physical IDs, not worker indices. No service or real GDB is started.
    const profile = path.join(output, `${name}.profile.toml`);
    const targets = cores.map(id => `[core_targets."${id}"]\nendpoint="fixture-core-${id}"\n`).join('');
    fs.writeFileSync(profile, environment + '[backends.tha6]\n' + targets);
    fs.writeFileSync(config, `version=3\n[tools]\nprofile=${q(profile)}\n[debug]\nchip="tha6412"\ncores=${JSON.stringify(cores)}\n` + session);
  } else {
    fs.writeFileSync(config, 'version=2\n' + environment + session);
  }
  const requests = initial === 'DISCONNECTED' ? [] : [{method: 'connect'}];
  if (mode === 'local' && initial !== 'READY') requests.push({method: 'run'});
  if (initial === 'RUNNING' && mode !== 'local') requests.push({method: 'continue'});
  if (mode === 'local' && initial === 'STOPPED') requests.push({method: 'pause'});
  requests.push({method: 'status'});
  if (close === 'disconnect') requests.push({method: 'disconnect'}, {method: 'status'});
  requests.push({method: 'quit'});
  requests.forEach((r, i) => r.id = i + 1);
  const script = path.join(output, `${name}.jsonl`);
  const input = requests.map(JSON.stringify).join('\n') + '\n';
  fs.writeFileSync(script, input);
  // A failed explicit quit must also propagate to the stdio client's exit code.
  const stdio = close === 'quit' && failure === 'verification';
  const args = stdio ? ['--headless', '--stdio'] : ['--script', script];
  const result = spawnSync(binary, ['--project', config, ...args], {
    input: stdio ? input : undefined, encoding: 'utf8', timeout: 30000, windowsHide: true
  });
  fs.writeFileSync(path.join(output, `${name}.events.jsonl`), result.stdout || '');
  fs.writeFileSync(path.join(output, `${name}.stderr.txt`), result.stderr || '');
  assert.ifError(result.error);
  assert(result.stdout.trim(), `${name}: ${result.stderr}`);
  const events = result.stdout.trim().split(/\r?\n/).map(JSON.parse);
  const responses = events.filter(e => e.event === 'response');
  const response = r => responses.find(e => e.id === r.id);
  const statuses = requests.filter(r => r.method === 'status').map(response);
  assert.equal(statuses[0].result.state, initial, name);
  const disconnect = response(requests.find(r => r.method === close));
  assert.equal(disconnect.ok, !failure, `${name}: ${disconnect.error}`);
  if (failure) {
    // Script mode stops on the first failed request and then cleans up.
    assert(events.some(e => e.event === 'snapshot' && e.snapshot.state === 'FAULT'), name);
  } else if (close === 'disconnect') assert.equal(statuses[1].result.state, 'DISCONNECTED', name);
  if (failure) assert.match(disconnect.error, failure === 'hang' ? /GDB did not exit after \^exit/ : failure === 'crash' ? /GDB exited unsuccessfully/ : new RegExp(`Fixture ${failure} failed`));
  else assert(responses.every(r => r.ok), name);
  assert.equal(result.status, failure ? 1 : 0, name);
  if (initial === 'DISCONNECTED') {
    assert(!fs.existsSync(transcript) && !fs.existsSync(marker), `${name}: unexpected GDB startup`);
    report.push({name, passed: true, commands: []});
    console.log(`PASS ${name}`);
    return;
  }
  const mi = fs.readFileSync(transcript, 'utf8').trim().split(/\r?\n/);
  const cleanupStart = mi.indexOf('-interpreter-exec console "delete breakpoints"');
  const exit = mi.slice(cleanupStart < 0 ? 0 : cleanupStart);
  const remoteResume = policy === 'resume' && mode !== 'local';
  const release = policy === 'disconnect' || remoteResume ? '-target-disconnect' : '-target-detach';
  if (initial === 'READY') {
    assert(!exit.includes('-target-detach') && !exit.includes('-target-disconnect'), name);
  } else {
    assert(cleanupStart >= 0, `${name}: breakpoints not cleared`);
    assert(exit.includes(release), `${name}: missing ${release}`);
    assert.equal(exit.includes('-exec-continue'), remoteResume && !hook, `${name}: wrong resume sequence`);
    if (remoteResume && !hook) assert(exit.indexOf('-exec-continue') < exit.indexOf(release), name);
    assert(exit.indexOf(release) < exit.indexOf('-gdb-exit'), name);
  }
  if (hook) {
    const ids = cores.length ? cores : [0];
    const expected = ids.flatMap(id => [
      '-interpreter-exec console "delete breakpoints"',
      ...(remoteResume && failure !== 'cleanup' ? [`-interpreter-exec console "monitor tha_resume_on_exit ${id}"`] : []),
      release, '-gdb-exit'
    ]);
    const lifecycle = mi.filter(c => c.includes('tha_resume_on_exit') || c.includes('delete breakpoints')
      || ['-target-detach', '-target-disconnect', '-gdb-exit'].includes(c));
    assert.deepEqual(lifecycle, expected, `${name}: missing, duplicated or out-of-order exit command`);
    assert.equal(mi.filter(c => c === '-exec-continue').length, Number(initial === 'RUNNING' && mode !== 'local'), name);
  }
  assert.equal(mi.filter(c => c === '-gdb-exit').length, cores.length || 1, `${name}: duplicate shutdown`);
  if (!['exit', 'hang', 'crash'].includes(failure)) assert.equal(fs.readFileSync(marker, 'utf8'), 'clean exit', name);
  report.push({name, passed: true, commands: exit});
  console.log(`PASS ${name}`);
}
for (const mode of ['remote', 'extended-remote', 'local'])
  for (const policy of ['resume', 'detach', 'disconnect'])
    for (const initial of ['STOPPED', 'RUNNING']) scenario(mode, policy, initial);
for (const policy of ['resume', 'detach', 'disconnect']) scenario('local', policy, 'READY');
for (const failure of ['continue', 'release', 'exit', 'hang', 'crash']) scenario('remote', 'resume', 'STOPPED', failure);
for (const close of ['disconnect', 'quit']) {
  for (const initial of ['STOPPED', 'RUNNING', 'DISCONNECTED'])
    scenario('extended-remote', 'resume', initial, '', true, close);
  scenario('extended-remote', 'resume', 'STOPPED', 'verification', true, close);
}
scenario('extended-remote', 'resume', 'STOPPED', 'cleanup', true);
scenario('remote', 'resume', 'RUNNING', '', true);
scenario('local', 'resume', 'STOPPED', '', true);
for (const policy of ['detach', 'disconnect']) scenario('extended-remote', policy, 'RUNNING', '', true);
scenario('extended-remote', 'resume', 'STOPPED', '', true, 'quit', [1, 3]);
fs.writeFileSync(path.join(output, 'report.json'), JSON.stringify(report, null, 2));
console.log(`PASS ${report.length} exit-policy scenarios: ${output}`);
