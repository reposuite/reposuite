#!/usr/bin/env node
'use strict';
const assert = require('assert');
const fs = require('fs');
const path = require('path');
const vm = require('vm');
const { EventEmitter } = require('events');

const source = fs.readFileSync(path.join(__dirname, '..', 'bin', 'reposuite.js'), 'utf8');

function launch(platform, arch, existing) {
  const checked = [];
  const errors = [];
  let launched;
  const fakeProcess = {
    platform, arch, argv: ['node', 'reposuite.js', 'setup', '--quiet'],
    on() {}, exit(code) { throw new Error(`exit ${code}`); },
  };
  const context = {
    __dirname: '/install/reposuite/bin', process: fakeProcess,
    console: { error: (...args) => errors.push(args.join(' ')) },
    require(name) {
      if (name === 'fs') return { existsSync: p => { checked.push(p); return p === existing; } };
      if (name === 'child_process') return { spawn: (...args) => { launched = args; return new EventEmitter(); } };
      return require(name);
    },
  };
  try { vm.runInNewContext(source, context); } catch (err) {
    if (err.message !== 'exit 1') throw err;
  }
  return { checked, errors, launched };
}

for (const [platform, packageName, binary] of [
  ['linux', 'linux-x64', 'reposuite'],
  ['win32', 'win32-x64', 'reposuite.exe'],
]) {
  const candidates = [
    `/install/@reposuite/${packageName}/bin/${binary}`,
    `/install/reposuite/node_modules/@reposuite/${packageName}/bin/${binary}`,
    `/install/reposuite/vendor/${packageName}/${binary}`,
  ];
  for (let i = 0; i < candidates.length; i++) {
    const result = launch(platform, 'x64', candidates[i]);
    assert.deepStrictEqual(result.checked, candidates.slice(0, i + 1));
    assert.strictEqual(result.launched[0], candidates[i]);
    assert.deepStrictEqual(Array.from(result.launched[1]), ['setup', '--quiet']);
    assert.strictEqual(result.launched[2].stdio, 'inherit');
  }
  const missing = launch(platform, 'x64');
  assert.deepStrictEqual(missing.checked, candidates);
  assert.match(missing.errors[0], new RegExp(`@reposuite/${packageName}`));
  assert.strictEqual(missing.launched, undefined);
}
for (const [platform, arch] of [['darwin', 'x64'], ['win32', 'arm64'], ['linux', 'arm64']]) {
  const result = launch(platform, arch);
  assert.deepStrictEqual(result.checked, []);
  assert.match(result.errors[0], /unsupported platform/);
  assert.strictEqual(result.launched, undefined);
}
console.log('launcher: OK');
