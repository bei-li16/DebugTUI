'use strict';
// Preload before the driver (including session.cjs's destructured imports).
// Log attempts before throwing so a caught exception still fails readiness.
const fs = require('node:fs');
const log = process.env.DEBUGTUI_READINESS_IO_LOG;
function block(api, methods, label) {
  for (const method of methods) {
    api[method] = function denied() {
      const operation = `${label}.${method}`;
      fs.appendFileSync(log, `${operation}\n`);
      throw Error(`Default hardware driver attempted ${operation}`);
    };
  }
}
for (const [name, methods] of Object.entries({
  child_process: ['spawn','spawnSync','exec','execSync','execFile','execFileSync','fork'],
  worker_threads: ['Worker'], net: ['connect','createConnection'], tls: ['connect'],
  dgram: ['createSocket'], http: ['request','get'], https: ['request','get'], http2: ['connect'],
})) block(require(`node:${name}`), methods, name);
block(require('node:child_process').ChildProcess.prototype, ['spawn'], 'ChildProcess');
block(require('node:net').Socket.prototype, ['connect'], 'Socket');
block(require('node:net').Server.prototype, ['listen'], 'Server');
for (const dns of [require('node:dns'), require('node:dns/promises')]) {
  block(dns, Object.keys(dns).filter(key => /^(lookup|resolve|reverse)/.test(key)), 'dns');
}
block(globalThis, ['fetch', 'WebSocket'], 'global');
require('node:module').syncBuiltinESMExports();
fs.writeFileSync(log, 'armed\n', {flag:'wx'});
