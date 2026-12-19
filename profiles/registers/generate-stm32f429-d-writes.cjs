'use strict';
// Run explicitly with a project directory, then select stm32f429-d-writes.toml
// as [registers].catalogue. Leave Automatic, debug.toml and existing files alone.
const fs = require('node:fs');
const path = require('node:path');
const {createHash} = require('node:crypto');

function checked(bytes, digest) {
  if (createHash('sha256').update(bytes).digest('hex') !== digest) {
    throw new Error('STM32F429 catalogue changed. Review F-07 before enabling D writers.');
  }
  return bytes.toString('utf8');
}

// Named parents resolve in the output directory first. The pinned F429 file
// replaces every inherited register, so only group declarations and the order
// of the original slots need to come from the two bundled parents.
function standalone(chip) {
  const slots = new Map();
  const id = block => /^id = "([^"]+)"$/m.exec(block)[1];
  const boundary = /(?=^\[\[registers\]\]$)/m;
  let groups = '';
  for (const [file, digest] of [
    ['armv7m-common.toml', '03245b1e9bde5b9b8dca1b3d48206fa97d021012f208d2474835091cf07ff3d4'],
    ['cortex-m4.toml', 'b28c3529b83961207142f91aa5f9b217951466f9720ff81ee16d28eeaa17120d'],
  ]) {
    const parent = checked(fs.readFileSync(path.join(__dirname, file)), digest);
    const [header, ...entries] = parent.split(boundary);
    groups += header.slice(header.indexOf('[[groups]]'));
    for (const entry of entries) slots.set(id(entry), null);
  }
  const [header, ...entries] = chip.split(boundary);
  for (const entry of entries) {
    const name = id(entry);
    if (slots.has(name) !== /^override = true$/m.test(entry)) {
      throw new Error(`Unexpected F429 override for ${name}`);
    }
    slots.set(name, entry.replace(/^override = true\n/m, ''));
  }
  const registers = [...slots.values()];
  if (registers.length !== 617 || registers.includes(null)) throw new Error('Incomplete F429 catalogue');
  return header.replace(/^extends = \["cortex-m4"\]\n/m, '') + groups + registers.join('');
}

function generate(source) {
  // Recheck the GDB bindings, raw layout, read effects and CPUID/MVFR0 gates on any change.
  const chip = checked(source, '0e0a7b0b47d17abf3a04584ebda5e08a8575f1c9a107c521d8ed78475bd1393b');

  // DDI0403E.e A2.5.2 defines each D as two complete S storage slots. Keep
  // the chip overrides, including their individual capacity and presence tests.
  let count = 0;
  const catalogue = standalone(chip)
    .replace(/^# The inherited Cortex-M4.*\n# Inherited NVIC/m, `# Standalone catalogue with the bundled Cortex-M4 and ARMv7-M groups and register order.
# NVIC`)
    .replace(/^# Local definitions add no writers\..*$/m, `# Explicit F-07 opt-in for D0..D15 in addition to the 16 core writers.
# Requires observed Cortex-M4 CPUID and MVFR0, frame 0 and unique GDB names.
# Each raw D write replaces both S halves. S aliases have no independent writer.
# Verification covers the GDB register view only. Physical writes remain unverified.
# FPSCR fields cover 0xf7c0009f. Read side effects and unknown reserved-bit
# write policy preclude automatic read/modify/write and verification.`)
    .replace(/^reader = \{ "kind" = "gdb", "name" = "(d\d+)" \}$/gm, (reader, name) => {
      if (count >= 16 || name !== `d${count}`) throw new Error(`Unexpected D reader ${name}`);
      count++;
      return `${reader}
writer = { kind = "gdb_integer", name = "${name}" }
write = { bits = 64, access = "read_write", effect = "modify", constraint = { kind = "none" }, read_side_effect = false, fields = [], reserved = "unknown", read_only_write = "unknown", verification = { kind = "modified" } }`;
    });
  if (count !== 16) throw new Error('Incomplete STM32F429 D register bank');
  return catalogue;
}

module.exports = generate;
if (require.main === module) {
  if (process.argv.length !== 3 || !process.argv[2]) {
    throw new Error('Usage: node generate-stm32f429-d-writes.cjs <project-directory>');
  }
  const source = fs.readFileSync(path.join(__dirname, 'stm32f429.toml'));
  const destination = path.join(process.argv[2], 'stm32f429-d-writes.toml');
  fs.writeFileSync(destination, generate(source), {flag: 'wx'});
}
