// Test-only server. Use fresh provider homes and only the fixture's private client directory.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const net = require('node:net');
const path = require('node:path');
const { setTimeout: delay } = require('node:timers/promises');

async function until(label, check) {
  const deadline = Date.now() + 20000;
  do {
    if (await check()) return;
    await delay(40);
  } while (Date.now() < deadline);
  assert.fail('Timed out waiting for ' + label);
}

async function serve(root, home, binary, hold, run, {claudeOrigin, signal, simulateCrash = false} = {}) {
  const probe = net.createServer();
  probe.listen(0, '127.0.0.1');
  await once(probe, 'listening');
  const { port } = probe.address();
  await new Promise(resolve => probe.close(resolve));
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(binary, ['serve', '--port', String(port), ...(hold ? ['--hold'] : [])], {
    cwd: root, stdio: ['ignore', 'ignore', 'pipe'],
    env: {
      ...(claudeOrigin && {
        SHELL: '/bin/bash', ANTHROPIC_API_KEY: 'synthetic', ANTHROPIC_BASE_URL: claudeOrigin,
        DISABLE_AUTOUPDATER: '1', CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1', DISABLE_TELEMETRY: '1'
      }),
      HTTP_PROXY: 'http://127.0.0.1:1', HTTPS_PROXY: 'http://127.0.0.1:1', NO_PROXY: '127.0.0.1',
      ACOM_HOME: home, HOME: path.join(root, 'home'), TMPDIR: root, PATH: path.join(root, 'bin'),
      CODEX_HOME: path.join(root, 'codex'), CLAUDE_CONFIG_DIR: path.join(root, 'claude') }
  });
  let errors = '';
  child.stderr.on('data', data => errors += data);
  await once(child, 'spawn');
  const exit = once(child, 'exit');
  const stop = () => {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGTERM');
  };
  signal?.addEventListener('abort', stop, {once:true});
  const api = async (route, body, expected = 200, method = body === undefined ? 'GET' : 'POST') => {
    const response = await fetch(base + route, { method, signal: AbortSignal.timeout(15000),
      headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    const value = await response.json();
    assert.equal(response.status, expected, `${method} ${route} got ${response.status} ${JSON.stringify(value)}`);
    return value;
  };
  try {
    await until('isolated startup', async () => {
      if (child.exitCode !== null || child.signalCode !== null) assert.fail(errors);
      try { return (await fetch(base + '/catalog', { signal: AbortSignal.timeout(1000) })).ok; }
      catch { return false; }
    });
    await run(api);
  } finally {
    signal?.removeEventListener('abort', stop);
    if (simulateCrash) child.kill('SIGKILL');
    else stop();
    const [code, reason] = await exit;
    assert.ok(simulateCrash ? reason === 'SIGKILL' : code === 0 || reason === 'SIGTERM',
      errors || `Unexpected server exit ${code} ${reason}`);
  }
}

module.exports = { serve, until };
