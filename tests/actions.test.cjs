const test = require('node:test');
const assert = require('node:assert/strict');
const { argsFor, statusFor } = require('../actions/lib/rivet.cjs');

function input(values = {}) {
  return key => ({ environment: 'staging', ...values })[key] || '';
}

test('deploy preserves paths and version strings as individual arguments', () => {
  const values = { config: 'config files/game.yml', file: 'builds/game $1.rbxl', place: 'main',
    version: '--example', 'badge-budget': '0', 'accept-private-server-price': 'false' };
  assert.deepEqual(argsFor('deploy', input(values)), ['--env=staging', '--config=config files/game.yml',
    'deploy', '--version=--example', '--badge-budget=0', '--place=main', '--file=builds/game $1.rbxl']);
  assert.ok(argsFor('deploy', input({ 'accept-private-server-price': 'true' })).includes('--accept-private-server-price'));
});

test('deploy passes recovery identity and source without a shell', () => {
  const source = JSON.stringify({run_id: 140, sha: 'a'.repeat(40)});
  assert.deepEqual(argsFor('deploy', input({'upload-source': source, 'retry-upload': 'id'})),
    ['--env=staging', 'deploy', '--upload-source=' + source, '--retry-upload=id']);
  assert.equal(argsFor('deploy', input({'resume-upload': 'id'})).at(-1), '--resume-upload=id');
});

test('provision reserves IDs with both CLI interfaces', () => {
  assert.deepEqual(argsFor('provision', input(), true), ['--env=staging', 'provision', '--reserve-ids']);
  assert.deepEqual(argsFor('provision', input(), false), ['--env=staging', 'provision']);
});

test('publish and rollback use CLI target defaults and explicit options', () => {
  assert.deepEqual(argsFor('publish', input()), ['--env=staging', 'publish']);
  assert.deepEqual(argsFor('rollback', input({ release: '-id', before: 'true', place: 'lobby' })),
    ['--env=staging', 'rollback', '--place=lobby', '--before', '--', '-id']);
  assert.deepEqual(argsFor('rollback', input({ release: 'release-id' })),
    ['--env=staging', 'rollback', '--', 'release-id']);
});

test('reject missing required values and invalid boolean inputs', () => {
  assert.throws(() => argsFor('deploy', input({ environment: '' })), /environment/);
  assert.throws(() => argsFor('rollback', input()), /release/);
  assert.throws(() => argsFor('rollback', input({ before: 'yes', release: 'id' })), /true or false/);
});

test('special dispositions preserve the command that emitted them', () => {
  assert.equal(statusFor('deploy', 3), 'build_required');
  assert.equal(statusFor('deploy', 4), 'recovery_required');
  assert.equal(statusFor('publish', 4), 'recovery_required');
  assert.equal(statusFor('rollback', 3), 'failed');
  assert.equal(statusFor('provision', 1), 'failed');
  assert.equal(statusFor('deploy', 0), 'success');
});
