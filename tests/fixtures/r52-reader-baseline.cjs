'use strict';
// Independent acceptance oracle. Never infer an expectation from a response,
// a selected catalogue, or a production decoder. No target/session operations.
const assert = require('node:assert/strict');
const commands = {
  cp15: 'aarch64 r52_read', selector: 'aarch64 r52_select', banked: 'aarch64 banked',
  vfp: 'aarch64 vfp', timer: 'aarch64 timer', pmu: 'aarch64 pmu', gic: 'aarch64 gic',
};
const labels = {cp15:'R52', banked:'banked', vfp:'VFP', timer:'Timer', pmu:'PMU', gic:'GIC'};
function word(text) {
  assert.equal(typeof text, 'string');
  assert.match(text, /^0x[0-9a-f]{8}$/i, 'Expected exactly 32 raw bits');
  return BigInt(text);
}
function raw(value) {
  assert.equal(value?.bits, 32);
  return word(value.hex);
}
function identity(expected) {
  const midr = word(expected), family = midr & 0xff0ffff0n;
  assert(family === 0x410fd130n || family === 0x410fd160n, 'Unreviewed Arm MIDR');
  const plus = family === 0x410fd160n;
  return {midr, plus, model: plus ? 'Cortex-R52+' : 'Cortex-R52', pmcr: plus ? 0x41162000n : 0x41132000n};
}
function responded(access, context) {
  assert.equal(access?.phase, 'responded');
  assert.deepEqual(access.context, context);
  assert(Number.isSafeInteger(access.timestamp_ms) && access.timestamp_ms >= 0 &&
    Number.isSafeInteger(access.completed_ms) && access.completed_ms >= access.timestamp_ms);
}
function checkExternalMidr(result, context, address, expected) {
  assert.equal(result.state, 'STOPPED'); assert.deepEqual(result.context, context);
  assert.equal(result.channel, 'apb'); assert.equal(result.target, 'APB_1');
  assert.equal(result.endpoint, '127.0.0.1:6666'); assert.equal(result.address, address);
  assert.equal(result.bits, 32); assert.equal(raw(result.raw), expected); assert.equal(result.value, Number(expected));
  assert.equal(result.atomic, false); assert.equal(context.frame, 0);
  assert.equal(address, {'core.0':0x80410d00,'core.1':0x80510d00}[context.core]);
  responded(result.access, context);
  assert.equal(result.access.command, `"APB_1" read_memory 0x${address.toString(16)} 32 1`);
  assert(result.source);
  assert.deepEqual(result.access.route, {kind:'tcl_memory', channel:'apb', target:'APB_1', endpoint:result.endpoint,
    configuration_source:result.source, address:`0x${address.toString(16)}`, bits:32, byte_order:'little',
    bus_width:32, count:1, atomic:false});
}
function checkDisabled(samples) {
  assert.equal(samples.find(s => s.id === 'midr')?.state, 'unsupported');
  assert(samples.every(s => ['unsupported','unavailable'].includes(s.state) && s.value === null));
  assert(samples.every(s => !s.provenance.access), 'No unsupported CP15 instruction may be sent');
}

// Check the protocol query and the one bounded operation inside the saved-target
// Tcl transaction. A matching substring in a second target's script is insufficient.
function checkCommand(command, target, kind, argument) {
  assert.deepEqual(command.match(/\btargets\s+[^;]+;/g), [`targets "${target}";`, 'targets $__dt_old;']);
  const protocol = {cp15:'r52',selector:'r52_selector'}[kind] ?? kind;
  const query = `aarch64 debugtui_${protocol}_protocol`, read = `${commands[kind]} ${argument}`;
  assert.deepEqual(command.match(/\baarch64\b[^{};]*/g), [query, read]);
  assert(command.includes(`{${read}}`));
  assert(command.indexOf(`targets "${target}";`) < command.indexOf(query));
  assert(command.indexOf(read) < command.indexOf('targets $__dt_old;'));
  assert.doesNotMatch(command, /\b(?:mrc|mcr|mrrc|mcrr|get_reg|set_reg|vfp_write|write_memory|resume|reset)\b/);
}

function readerBaseline(spec, core, adapter) {
  const expected = adapter === 'capabilities' ? spec.expected_raw.midr : spec.expected_midr;
  const {midr, plus, model, pmcr} = identity(expected);
  if (spec.expected_midr !== undefined) assert.equal(word(spec.expected_midr), midr);
  if (spec.values) assert.equal(word(spec.values.midr), midr);
  if (spec.peer_values) assert.equal(word(spec.peer_values.midr), midr);
  if (adapter === 'pmu') assert.equal(word(spec.registers.find(r => r.id === 'pmcr')?.expected) & 0xffffff80n, pmcr);
  if (spec.expected_raw?.pmcr !== undefined) assert.equal(word(spec.expected_raw.pmcr) & 0xffffff80n, pmcr);
  if (plus && ['mpu','selector'].includes(adapter)) assert(spec.current_debug, 'D16 requires native current Debug evidence');
  if (plus && adapter === 'timer') assert.equal(spec.require_timer_adapter, true, 'No legacy MRRC for D16');
  const native = plus || adapter === 'cp15' || !!spec.current_debug;
  const endpoint = spec.current_debug?.endpoint ?? spec.endpoint;
  const target = name => spec.current_debug?.targets?.[name] ?? (name === core ? spec.target : spec.peer_target);
  if (native) {
    assert(endpoint && target(core), 'Declare independent native target and endpoint');
    if (spec.peer_core) assert(target(spec.peer_core) && target(spec.peer_core) !== target(core), 'Distinct peer target required');
  }
  const routes = new Map();
  let selected;
  function listing(list, name = core, disabled = false) {
    selected = undefined;
    assert(name === core || (spec.peer_core && name === spec.peer_core));
    assert.equal(list.context.core, name); assert.equal(list.context.frame, 0);
    assert(Number.isSafeInteger(list.context.generation) && Number.isSafeInteger(list.context.session));
    assert.equal(list.catalogue.cpu, model.toLowerCase());
    assert.equal(list.configuration.core, name);
    const setting = (...keys) => {
      const matches = list.configuration.settings.filter(s => s.path.length === keys.length && keys.every((k,i) => k === s.path[i]));
      assert.equal(matches.length, 1, `Missing or duplicate ${keys.join('.')}`);
      return matches[0].value;
    };
    if (plus) {
      for (const [key, command] of Object.entries(commands)) {
        const actual = setting(`${key}_command`);
        if (disabled || adapter === 'bundled' || key === 'cp15' || key === adapter || actual !== '')
          assert.equal(actual, disabled ? '' : command, `Unexpected ${key} reader`);
      }
      for (const key of ['vfp_write_command','cp15_64_command','isb_command']) assert.equal(setting(key), '');
    } else {
      if (native) assert.equal(setting('cp15_command'), commands.cp15);
      if (['banked','vfp','pmu','gic'].includes(adapter) || (adapter === 'timer' && spec.require_timer_adapter) ||
          (adapter === 'selector' && native)) assert.equal(setting(`${adapter}_command`), commands[adapter]);
    }
    if (disabled) { assert(plus && adapter === 'bundled'); return; }
    if (native || !['capabilities','mpu','selector'].includes(adapter)) {
      const route = {target:setting('targets',name), endpoint:setting('tcl_endpoint')};
      assert(route.target && route.endpoint);
      if (target(name)) assert.equal(route.target, target(name));
      if (endpoint) assert.equal(route.endpoint, endpoint);
      if (routes.has(name)) assert.deepEqual(route, routes.get(name));
      for (const [other, peer] of routes) if (other !== name) assert.notDeepEqual(route, peer);
      routes.set(name, route);
    }
    selected = list.context;
  }
  function receipt(sample, context, kind, request) {
    assert.equal(sample.state, 'valid', `${sample.id}: ${sample.detail}`);
    assert.deepEqual(context, selected); assert.equal(context.frame, 0); assert.deepEqual(sample.context, context);
    assert.equal(sample.owner, `core:${context.core}`); assert.equal(sample.view, 'physical_core');
    const access = sample.provenance?.access;
    responded(access, context);
    const route = routes.get(context.core);
    assert(route, 'Missing selected physical route');
    assert.equal(access.route.kind, 'tcl_register'); assert.equal(access.route.target, route.target);
    assert.equal(access.route.endpoint, route.endpoint);
    const field = ['cp15','selector'].includes(kind) ? 'r52_core' : kind;
    const fields = ['r52_core','banked','vfp','timer','pmu','gic'].filter(key => access[key] != null);
    assert.deepEqual(fields, [field], 'Expected one physical proof for the requested reader');
    const proof = access[field];
    assert.equal(raw(proof?.midr), midr, 'Receipt differs from independent MIDR');
    const dscr = raw(proof.dscr), el = kind === 'banked' ? spec.expected_debug_el : 2;
    raw(proof.dspsr); raw(proof.dlr);
    assert.equal(Number((dscr >> 8n) & 3n), el); assert(dscr & 0x01000000n);
    assert.equal(dscr & 0x1c0000c0n, 0n); assert.equal(dscr & (1n << BigInt(10 + el)), 0n);
    if (el === 2) assert.equal(dscr & 0x8000n, 0n, 'EDSCR.HDD must be clear');
    const id = sample.id;
    let name = id;
    if (kind === 'selector') {
      assert(['mpu_el1','mpu_el2'].includes(request.kind));
      const bank = request.kind === 'mpu_el2' ? 'el2' : 'el1';
      const selector = bank === 'el2' ? 'hprselr' : 'prselr';
      assert(Number.isInteger(request.index) && request.index >= 0);
      assert(['bar','lar'].some(part => id === `${bank === 'el2' ? 'h' : ''}pr${part}${request.index}`));
      raw(sample.value);
      assert.equal(access.route.operation, `Selector ${selector} index ${request.index}`);
      assert.equal(sample.source, `openocd:selector:${route.target}:${selector}:${request.index}`);
      assert.equal(proof.bank, bank); assert.equal(raw(proof.capacity), word(request.expected_capacity));
      const count = Number((raw(proof.capacity) >> (bank === 'el2' ? 0n : 8n)) & 255n);
      assert([16,20,24].includes(count) && request.index < count);
      checkCommand(access.command, route.target, kind, `${bank} ${request.index} ${count} 0x${midr.toString(16).padStart(8,'0')}`);
    } else {
      // S/D/Q aliases may share one transaction only within the same D pair.
      if (kind === 'vfp' && /^[sdq]\d+$/.test(id)) {
        const first = 2 * Math.floor(Number(id.slice(1)) / ({s:4,d:2,q:1})[id[0]]);
        assert.equal(access.vfp_pair?.first_d, first);
        name = access.route.operation.slice('VFP read '.length);
        assert([`d${first}`,`d${first+1}`,`q${first/2}`].includes(name));
      }
      assert.equal(access.route.operation, `${labels[kind]} read ${name}`);
      checkCommand(access.command, route.target, kind, `"${name}"`);
    }
    if (kind === 'cp15') {
      assert.equal(sample.source, `openocd:${commands.cp15}`); raw(sample.value);
      if (id === 'midr') assert.equal(raw(sample.value), midr);
      const banked = /^(?:h?(?:prselr|pr[bl]ar\d+|mair[01])|hprenr)$/.test(id);
      assert(banked || ['midr','mpidr','id_pfr1','id_dfr0','sctlr','hsctlr','cpacr','hcr','mpuir','hmpuir'].includes(id));
      const bank = banked ? (id.startsWith('h') ? 'el2' : 'el1') : 'none';
      assert.equal(proof.bank, bank);
      const capacity = raw(proof.capacity);
      if (bank === 'none') assert.equal(capacity, 0n);
      else {
        const count = Number((capacity >> (bank === 'el2' ? 0n : 8n)) & 255n);
        assert([16,20,24].includes(count));
        const values = context.core === core ? spec.values : spec.peer_values;
        const expectedCapacity = values?.[bank === 'el2' ? 'hmpuir' : 'mpuir'];
        if (expectedCapacity !== undefined) assert.equal(capacity, word(expectedCapacity));
        if (context.core === core) {
          const view = spec.views?.find(v => v.bank === bank);
          if (view) assert.equal(count, view.count);
          for (const r of spec.requests ?? []) if (r.kind === `mpu_${bank}`) assert.equal(capacity, word(r.expected_capacity));
        }
        const region = /pr[bl]ar(\d+)$/.exec(id);
        if (region) assert(Number(region[1]) < count);
      }
    }
    if (['timer','pmu','gic'].includes(kind)) {
      assert.equal(sample.source, `openocd:${commands[kind]}`);
      assert.equal(proof.read_method, sample.value.bits === 64 ? 'mrrc64' : 'mrc32');
    }
    if (kind === 'banked') {
      assert.equal(sample.source, `openocd:${commands.banked}:${id}`); raw(sample.value);
      const method = el === 0 || id === 'sp_hyp' || (id.endsWith('_usr') && id !== 'sp_usr') ? 'mov32' :
        id === 'spsr_hyp' ? 'mrs32' : 'banked_mrs32';
      assert.equal(proof.read_method, method);
    }
    if (kind === 'vfp') {
      assert.equal(raw(proof.hcptr) & 0x400n, 0n);
      const index = Number(id.slice(1)), parent = `d${Math.floor(index / 2)}`;
      const source = /^s\d+$/.test(id) ? `alias:${parent}@${32 * (index % 2)} <- openocd:${commands.vfp}:${parent}` : `openocd:${commands.vfp}:${id}`;
      assert.equal(sample.source, source);
      if (!/^[sdq]\d+$/.test(id)) raw(sample.value);
    }
    if (kind === 'pmu') {
      assert.equal(raw(proof.pmcr) & 0xffffff80n, pmcr, 'PMCR does not match MIDR');
      assert.equal((raw(proof.id_dfr0) >> 24n) & 15n, 3n); raw(proof.hdcr); assert(raw(proof.pmselr) <= 31n);
      if (id === 'pmcr' || id === 'pmselr') assert.equal(raw(sample.value), raw(proof[id]));
    }
    if (kind === 'gic') {
      assert.equal(proof.view, id.startsWith('ich_') ? 'hypervisor_ich' : 'physical_icc');
      assert.equal(raw(proof.id_pfr1) >> 28n, 1n); assert.equal(raw(proof.icc_hsre), 15n); assert.equal(raw(proof.icc_sre), 7n);
      assert.equal(raw(proof.icc_ctlr) & ~3n, 0x400n); assert.equal(raw(proof.ich_vtr), 0x90180003n);
      for (const key of ['hcr','ich_hcr','hstr']) raw(proof[key]);
      const value = raw(sample.value);
      if (['icc_ctlr','icc_hsre','icc_sre','ich_vtr','ich_hcr'].includes(id)) assert.equal(value, raw(proof[id]));
    }
    return proof;
  }
  function probe(observed, context) {
    assert.deepEqual(selected, context); assert.deepEqual(observed.context, context);
    const matches = observed.samples.filter(s => s.id === 'midr'); assert.equal(matches.length, 1);
    const sample = matches[0];
    assert.equal(sample.state, 'valid'); assert.equal(sample.owner, `core:${context.core}`);
    assert.deepEqual(sample.context, context); assert.equal(raw(sample.value), midr);
    assert.equal(observed.identity.model, model);
    assert.equal(observed.identity.part, plus ? 0xd16 : 0xd13);
    assert.equal(observed.identity.implementer, 0x41); assert.equal(observed.identity.architecture, 15);
    assert.equal(observed.identity.variant, Number(midr >> 20n & 15n));
    assert.equal(observed.identity.revision, Number(midr & 15n));
    if (native) receipt(sample, context, 'cp15');
    for (const s of observed.samples) {
      if (s.state !== 'valid') continue;
      if (s.id === 'pmcr') assert.equal(raw(s.value) & 0xffffff80n, pmcr);
      if (!plus) continue;
      if (['mpuir','hmpuir','cpacr'].includes(s.id)) receipt(s, context, 'cp15');
      if (s.id === 'pmcr') receipt(s, context, 'pmu');
      if (['icc_ctlr','ich_vtr'].includes(s.id)) receipt(s, context, 'gic');
      if (['fpsid','mvfr0','mvfr1','mvfr2','fpexc'].includes(s.id)) receipt(s, context, 'vfp');
    }
  }
  return {midr, model, plus, listing, probe, receipt};
}

function mmioBaseline(spec) {
  assert.equal(spec.mapping_verified, true);
  assert.notEqual(Array.isArray(spec.words), Array.isArray(spec.registers));
  const entries = spec.words ?? spec.registers;
  const value = id => word(entries.find(e => e.id === id)?.expected);
  const {midr, plus, model} = identity(spec.expected_midr);
  assert.equal(value('ed_midr'), midr);
  if (plus) assert.equal(midr, 0x410fd161n, 'Only D16 r0p1 GIC IIDR reviewed');
  // D13 static fixture predates the revision-specific fresh probe. Keep its
  // independent raw values separate from the fresh capacity proof.
  const legacy = spec.software_example === true && spec.registers && midr === 0x411fd134n;
  const iidr = plus ? 0x0500143bn : legacy ? 0x0100043bn :
    0x0100043bn | ((midr >> 20n & 15n) << 16n) | ((midr & 15n) << 12n);
  for (const id of ['gicd_iidr','gicr_iidr']) assert.equal(value(id), iidr, id);
  return {midr, plus, model};
}
module.exports = {readerBaseline, mmioBaseline, checkExternalMidr, checkDisabled};
