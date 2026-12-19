'use strict';
// Synthetic receipts and unchanged D13 examples only. No Session or target model.
const assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path');
const {readerBaseline, mmioBaseline, checkExternalMidr, checkDisabled} = require('./r52-reader-baseline.cjs');
const example = name => JSON.parse(fs.readFileSync(path.join(__dirname, `${name}-board.example.json`), 'utf8'));
const d16 = {expected_midr:'0x410fd161', target:'core.0', endpoint:'127.0.0.1:6666'};
const context = {session:1, generation:7, frame:0, core:'core.0'};
const raw = hex => ({bits:32, hex});
const changed = (value, alter) => { const copy = structuredClone(value); alter(copy); return copy; };
const commands = {cp15:'r52_read', selector:'r52_select', banked:'banked', vfp:'vfp', timer:'timer', pmu:'pmu', gic:'gic'};
function listing(disabled = false) {
  const settings = Object.entries(commands).map(([key,op]) => ({path:[`${key}_command`], value:disabled ? '' : `aarch64 ${op}`}));
  for (const key of ['cp15_64_command','isb_command','vfp_write_command']) settings.push({path:[key], value:''});
  settings.push({path:['targets','core.0'], value:'core.0'}, {path:['tcl_endpoint'], value:'127.0.0.1:6666'});
  return {context, catalogue:{cpu:'cortex-r52+'}, configuration:{core:'core.0', settings}};
}
function sample(kind, id, operation, value, extra) {
  const field = ['cp15','selector'].includes(kind) ? 'r52_core' : kind;
  const command = `aarch64 ${commands[kind]}`;
  const protocol = {cp15:'r52',selector:'r52_selector'}[kind] ?? kind;
  const argument = kind === 'selector' ? 'el1 23 24 0x410fd161' : `"${id}"`;
  const source = kind === 'selector' ? 'openocd:selector:core.0:prselr:23' :
    `openocd:${command}` + (['banked','vfp'].includes(kind) ? `:${id}` : '');
  return {id, state:'valid', view:'physical_core', owner:'core:core.0', context, value:raw(value), source,
    provenance:{access:{context, phase:'responded', timestamp_ms:5, completed_ms:7,
      route:{kind:'tcl_register', target:'core.0', endpoint:'127.0.0.1:6666', operation},
      command:`targets "core.0"; catch {aarch64 debugtui_${protocol}_protocol}; catch {${command} ${argument}}; targets $__dt_old;`,
      [field]:{midr:raw('0x410fd161'), dscr:raw('0x01050213'), dspsr:raw('0xa200041a'), dlr:raw('0x81234568'), ...extra}}}};
}
const cpu = () => sample('cp15','midr','R52 read midr','0x410fd161',{bank:'none',capacity:raw('0x00000000')});
const observed = () => ({context, identity:{model:'Cortex-R52+', part:0xd16, implementer:65, architecture:15, variant:0, revision:1}, samples:[cpu()]});
module.exports = async suite => {
  await suite.test('R52-BASELINES','Retain D13 examples and reject malformed or mixed identity baselines', () => {
    const examples = {cp15:'register-r52-core', mpu:'r52-native-mpu', selector:'r52-native-selector', capabilities:'register-capabilities',
      banked:'register-banked', vfp:'register-vfp', timer:'register-timer', pmu:'register-pmu', gic:'register-gic'};
    for (const [kind, name] of Object.entries(examples)) {
      const spec = example(name); assert.equal(spec.software_example, true);
      assert.equal(readerBaseline(spec,'core0',kind).model,'Cortex-R52');
    }
    assert.equal(readerBaseline(example('mpu-regions'),'core0','mpu').model,'Cortex-R52');
    assert.equal(readerBaseline(example('register-selectors'),'core0','selector').model,'Cortex-R52');
    for (const expected_midr of ['0x410fd16','0x1410fd161','0x410fd141','0x510fd161','0x410ed161',0x410fd161,undefined])
      assert.throws(() => readerBaseline({...d16,expected_midr},context.core,'cp15'));
    assert.throws(() => readerBaseline({...d16,...example('register-r52-core'),expected_midr:'0x410fd161'},'core0','cp15'));
    assert.throws(() => readerBaseline({...d16,peer_core:'core.1',peer_target:'core.0'},context.core,'cp15'));
    assert.throws(() => readerBaseline({...d16,target:null},context.core,'cp15'));
    for (const kind of ['selector','mpu','timer']) assert.throws(() => readerBaseline(d16,context.core,kind));
    return {d13_examples:[...Object.values(examples),'mpu-regions','register-selectors']};
  });
  await suite.test('THA-D16-CONFIG','Verify seven bundled native reader declarations and explicit legacy denial', () => {
    const file = path.join(__dirname,'../../tools/devices/tha6206.toml');
    const source = fs.readFileSync(file,'utf8');
    const declared = [...source.matchAll(/^([a-z0-9_]+_command)\s*=\s*"([^"]*)"/gm)].map(m => [m[1],m[2]]);
    assert.equal(declared.length,7); assert.match(source,/^cpu\s*=\s*"cortex-r52\+"/m);
    const reader = readerBaseline(d16,context.core,'bundled');
    const list = listing();
    for (const entry of list.configuration.settings.slice(0,7)) {
      assert.equal(Object.fromEntries(declared)[entry.path[0]],entry.value);
      assert.throws(() => reader.listing(changed(list, l => {l.configuration.settings.find(s => s.path[0]===entry.path[0]).value='';})));
    }
    assert.throws(() => reader.listing(changed(list, l => {l.configuration.settings[0].value='aarch64 mrc';})));
    assert.throws(() => reader.listing(changed(list, l => {l.configuration.settings[9].value='aarch64 vfp_write';})));
    assert.throws(() => reader.listing(listing(true)));
    reader.listing(listing(true),context.core,true);
    const denied = [{id:'midr',state:'unsupported',value:null,provenance:{access:null}}];
    checkDisabled(denied);
    for (const patch of [{value:raw('0x410fd161')},{state:'valid'},{provenance:{access:{}}}])
      assert.throws(() => checkDisabled([{...denied[0],...patch}]));
    return {declarations:Object.fromEntries(declared)};
  });
  await suite.test('THA-D16-IDENTITY','Cross-check independent APB, CPU MIDR, model, context and native receipt', () => {
    const reader = readerBaseline(d16,context.core,'bundled'); reader.listing(listing());
    const address = 0x80410d00;
    const external = {context,state:'STOPPED',value:0x410fd161,raw:raw('0x410fd161'),bits:32,address,atomic:false,channel:'apb',
      target:'APB_1',endpoint:d16.endpoint,source:'fixture',access:{context,phase:'responded',timestamp_ms:1,completed_ms:2,
        command:'"APB_1" read_memory 0x80410d00 32 1',
        route:{kind:'tcl_memory',address:'0x80410d00',bits:32,bus_width:32,count:1,atomic:false,byte_order:'little',
          channel:'apb',target:'APB_1',configuration_source:'fixture',endpoint:d16.endpoint}}};
    checkExternalMidr(external,context,address,reader.midr);
    for (const patch of [{address:0x80510d00},{value:0x410fd162},{target:'AHB_3'},{bits:64},{atomic:true},
      {access:{...external.access,command:'"APB_1" read_memory 0x80510d00 32 1'}}])
      assert.throws(() => checkExternalMidr({...external,...patch},context,address,reader.midr));
    const peer = changed(external, r => {
      r.context.core = 'core.1'; r.address = 0x80510d00;
      r.access.command = '"APB_1" read_memory 0x80510d00 32 1'; r.access.route.address = '0x80510d00';
    });
    checkExternalMidr(peer, peer.context, peer.address, reader.midr);
    assert.throws(() => checkExternalMidr({...peer,context,access:{...peer.access,context}},context,peer.address,reader.midr));
    reader.probe(observed(),context);
    for (const patch of [{model:'Cortex-R52'},{part:0xd13},{implementer:0x51},{revision:0}])
      assert.throws(() => reader.probe(changed(observed(), p => Object.assign(p.identity,patch)),context));
    const valid = cpu();
    for (const patch of [{state:'stale'}, {owner:'core:core.1'}, {value:raw('0x410fd162')}, {source:'gdb:midr'},
      {context:{...context,generation:8}}, {view:'selected_frame'}, {provenance:{}}])
      assert.throws(() => reader.receipt({...valid,...patch},context,'cp15'));
    const access = valid.provenance.access;
    for (const patch of [{phase:'started'},{completed_ms:4},{context:{...context,frame:1}},{command:'aarch64 mrc'},
      {command:`${access.command} catch {aarch64 r52_read "sctlr"}`},{command:`targets "core.1"; ${access.command}`},
      {command:access.command.replace('targets $__dt_old;', '')},{command:`${access.command} resume`},{pmu:{}},
      ...['kind','target','endpoint','operation'].map(k => ({route:{...access.route,[k]:'other'}}))])
      assert.throws(() => reader.receipt(changed(valid,s => Object.assign(s.provenance.access,patch)),context,'cp15'));
    for (const patch of [{midr:raw('0x410fd162')},{midr:raw('0x411fd134')},{midr:{bits:64,hex:'0x410fd161'}},
      {dscr:raw('0x01058213')},{dscr:raw('0x01050113')},{dscr:raw('0x01050253')},{dspsr:raw('0x1a')},{dlr:null},
      {capacity:raw('0x00001800')},{bank:'el2'}])
      assert.throws(() => reader.receipt(changed(valid,s => Object.assign(s.provenance.access.r52_core,patch)),context,'cp15'));
    return {synthetic:true,midr:d16.expected_midr};
  });
  await suite.test('R52-NATIVE-RECEIPTS','Bind all seven D13 and D16 readers to their operations and reject crossed receipts', () => {
    const examples = [
      ['cp15',cpu()],
      ['selector',sample('selector','prbar23','Selector prselr index 23','0x2017001b',{bank:'el1',capacity:raw('0x00001800')})],
      ['banked',sample('banked','sp_irq','banked read sp_irq','0x51000000',{read_method:'banked_mrs32'})],
      ['vfp',sample('vfp','fpsid','VFP read fpsid','0x41034021',{hcptr:raw('0x00000000')})],
      ['timer',sample('timer','cntfrq','Timer read cntfrq','0x00100000',{read_method:'mrc32'})],
      ['pmu',sample('pmu','pmcr','PMU read pmcr','0x41162048',{read_method:'mrc32',pmcr:raw('0x41162048'),
        id_dfr0:raw('0x03010066'),hdcr:raw('0x00400e02'),pmselr:raw('0x00000003')})],
      ['gic',sample('gic','icc_ctlr','GIC read icc_ctlr','0x00000403',{read_method:'mrc32',view:'physical_icc',
        id_pfr1:raw('0x10111011'),icc_hsre:raw('0x0000000f'),icc_sre:raw('0x00000007'),icc_ctlr:raw('0x00000403'),
        ich_vtr:raw('0x90180003'),hcr:raw('0x00000038'),ich_hcr:raw('0x00007c01'),hstr:raw('0x00001000')})],
    ];
    const request = example('r52-native-selector').requests[0];
    const reader = readerBaseline({...d16,expected_debug_el:2},context.core,'bundled');reader.listing(listing());
    const pmu = example('register-pmu'), d13Midr = example('register-r52-core').expected_midr;
    assert.equal(d13Midr,'0x411fd134');
    const d13 = readerBaseline({...d16,expected_midr:d13Midr,expected_debug_el:2},context.core,'cp15');
    assert.throws(() => d13.listing(listing()));
    d13.listing(changed(listing(), l => { l.catalogue.cpu = 'cortex-r52'; }));
    for (const [kind,s] of examples) {
      reader.receipt(s,context,kind,request);
      const field = ['cp15','selector'].includes(kind) ? 'r52_core' : kind;
      const original = changed(s, x => {
        const proof = x.provenance.access[field]; proof.midr = raw(d13Midr);
        if (kind === 'cp15') x.value = raw(d13Midr);
        if (kind === 'selector') x.provenance.access.command = x.provenance.access.command.replace(d16.expected_midr, d13Midr);
        if (kind === 'banked' || kind === 'vfp') proof.dscr = raw('0x01000200');
        if (kind === 'pmu') x.value = proof.pmcr = raw(pmu.registers.find(r=>r.id==='pmcr').expected);
      });
      d13.receipt(original,context,kind,request);
      assert.throws(() => d13.receipt(s,context,kind,request));
      assert.throws(() => reader.receipt(original,context,kind,request));
      assert.throws(() => reader.receipt(changed(s,x => {x.provenance.access.route.target='core.1';}),context,kind,request));
      assert.throws(() => reader.receipt({...s,source:'gdb:'+s.id},context,kind,request));
    }
    const selected = examples.find(([kind]) => kind === 'selector')[1];
    for (const suffix of ['', ' 0x410fd162', ' 0x411fd134']) {
      const stale = changed(selected, s => { s.provenance.access.command = s.provenance.access.command.replace(' 0x410fd161', suffix); });
      assert.throws(() => reader.receipt(stale,context,'selector',request));
    }
    assert.throws(() => reader.receipt({...selected,id:'prbar22'},context,'selector',request));
    assert.throws(() => reader.receipt(selected,context,'selector',{...request,expected_capacity:'0x00001400'}));
    assert.throws(() => readerBaseline({...pmu,...d16},context.core,'pmu'));
    pmu.registers.find(r=>r.id==='pmcr').expected='0x41162000';
    assert.equal(readerBaseline({...pmu,...d16},context.core,'pmu').model,'Cortex-R52+');
    assert.throws(() => readerBaseline(pmu,'default','pmu'));
    const bad = changed(examples.find(([kind])=>kind==='pmu')[1],s => {s.value=s.provenance.access.pmu.pmcr=raw('0x41132048');});
    assert.throws(() => reader.receipt(bad,context,'pmu'));
    const gic = examples.find(([kind])=>kind==='gic')[1];
    for (const patch of [{icc_ctlr:raw('0x00000401')},{view:'hypervisor_ich'},{ich_vtr:raw('0x90180007')}])
      assert.throws(() => reader.receipt(changed(gic,x => Object.assign(x.provenance.access.gic,patch)),context,'gic'));
    const fp = examples.find(([kind])=>kind==='vfp')[1];
    assert.throws(() => reader.receipt(changed(fp,x => {x.provenance.access.vfp.hcptr=raw('0x00000400');}),context,'vfp'));
    return {synthetic:true,midrs:[d13Midr,d16.expected_midr],adapters:examples.map(([kind]) => kind)};
  });
  await suite.test('R52-MMIO-IDENTITY','Keep D13 raw and fresh baselines distinct and limit D16 GIC IIDR to r0p1', () => {
    for (const name of ['register-mmio','register-mmio-probe']) {
      const spec = example(name), entries = spec.words ?? spec.registers;
      assert.equal(mmioBaseline(spec).model,'Cortex-R52');
      const entry = id => entries.find(e => e.id===id);
      if (spec.registers) {
        assert.throws(() => mmioBaseline({...spec,software_example:false}));
        const physical = changed(spec, x => {
          x.software_example = false;
          for (const e of x.registers.filter(e => e.id.endsWith('_iidr'))) e.expected = '0x0101443b';
        });
        assert.equal(mmioBaseline(physical).model,'Cortex-R52');
      }
      spec.expected_midr = d16.expected_midr;
      assert.throws(() => mmioBaseline(spec));
      entry('ed_midr').expected = spec.expected_midr;
      for (const id of ['gicd_iidr','gicr_iidr']) {assert.throws(() => mmioBaseline(spec));entry(id).expected='0x0500143b';}
      assert.equal(mmioBaseline(spec).model,'Cortex-R52+');
      assert.throws(() => mmioBaseline({...spec,mapping_verified:false}));
      spec.expected_midr = entry('ed_midr').expected = '0x410fd162';
      entry('gicd_iidr').expected = entry('gicr_iidr').expected = '0x0500243b';
      assert.throws(() => mmioBaseline(spec));
    }
    return {synthetic:true,reviewed_midr:'0x410fd161',gic_iidr:'0x0500143b'};
  });
};
