const { spawn } = require('node:child_process');
const { randomUUID } = require('node:crypto');
const { appendFileSync } = require('node:fs');
const { resolve } = require('node:path');
const { createInterface } = require('node:readline');

const stringOptions = {
  provision: ['version', 'badge-budget'],
  deploy: ['version', 'badge-budget', 'place', 'file', 'upload-source', 'retry-upload', 'resume-upload'],
  publish: ['place', 'file'],
  rollback: ['place'],
};

function argsFor(command, input, legacyReserve = false) {
  const environment = input('environment');
  if (!environment) throw new Error('The environment input is required.');
  const args = ['--env=' + environment];
  if (input('config')) args.push('--config=' + input('config'));
  args.push(command);
  for (const name of stringOptions[command]) {
    if (input(name)) args.push('--' + name + '=' + input(name));
  }
  const flag = { deploy: 'accept-private-server-price', rollback: 'before' }[command];
  if (flag) {
    const value = input(flag) || 'false';
    if (value !== 'true' && value !== 'false') throw new Error(flag + ' must be true or false.');
    if (value === 'true') args.push('--' + flag);
  }
  if (command === 'provision' && legacyReserve) args.push('--reserve-ids');
  if (command === 'rollback') {
    if (!input('release')) throw new Error('The release input is required.');
    args.push('--', input('release'));
  }
  return args;
}

function execute(args, cwd, onLine, quiet = false) {
  return new Promise((ok, fail) => {
    const child = spawn('rivet', args, { cwd, stdio: ['ignore', 'pipe', 'inherit'], shell: false });
    if (!quiet) child.stdout.pipe(process.stdout, { end: false });
    const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
    lines.on('line', onLine);
    const interrupt = () => child.kill('SIGINT');
    const terminate = () => child.kill('SIGTERM');
    process.on('SIGINT', interrupt);
    process.on('SIGTERM', terminate);
    child.once('error', fail);
    child.once('close', (code, signal) => {
      process.off('SIGINT', interrupt);
      process.off('SIGTERM', terminate);
      ok(code ?? (signal === 'SIGINT' ? 130 : signal === 'SIGTERM' ? 143 : 1));
    });
  });
}

function statusFor(command, code) {
  if (code === 0) return 'success';
  if (code === 3 && command === 'deploy') return 'build_required';
  if (code === 4 && ['deploy', 'publish'].includes(command)) return 'recovery_required';
  return 'failed';
}

async function main(command) {
  const input = name => process.env['INPUT_' + name.toUpperCase()] || '';
  let code = 1;
  let lastLine = '';
  // CLI logs can include text from the game config or Roblox. Treat the entire stream as plain text.
  const marker = randomUUID();
  console.log('::stop-commands::' + marker);
  try {
    const cwd = resolve(process.env.GITHUB_WORKSPACE || process.cwd(), input('working-directory') || '.');
    let legacyReserve = false;
    if (command === 'provision') {
      // Rivet 0.1 requires this flag. In later versions reservation is the default and the flag is hidden.
      const probe = await execute(['provision', '--help'], cwd, line => {
        if (/^\s*--reserve-ids(?:\s|$)/.test(line)) legacyReserve = true;
      }, true);
      if (probe !== 0) throw new Error('Could not inspect the installed rivet provision command.');
    }
    const args = argsFor(command, input, legacyReserve);
    code = await execute(args, cwd, line => { if (line.trim()) lastLine = line.trim(); });
  } catch (error) {
    console.error('Rivet action: ' + error.message);
    if (error.code === 'ENOENT') console.error('Check the working directory and install rivet on PATH before this step.');
  } finally {
    console.log('\n::' + marker + '::');
  }
  const outputs = ['status=' + statusFor(command, code), 'exit-code=' + code];
  if (command !== 'provision') {
    const release = /^release ([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})$/i.exec(lastLine);
    outputs.push('release-id=' + (code === 0 && release ? release[1] : ''));
  }
  try {
    appendFileSync(process.env.GITHUB_OUTPUT, outputs.join('\n') + '\n');
    process.exitCode = code;
  } catch (error) {
    console.error('Could not write GitHub step outputs: ' + error.message);
    process.exitCode = 1;
  }
}

module.exports = { argsFor, main, statusFor };
