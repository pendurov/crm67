// CRM 67 — изменённая версия today CRM, 2027-01-01.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { setTimeout as delay } from 'node:timers/promises';
import { freePort } from './lib/free-port.mjs';

for (const script of ['demo', 'public-demo']) {
  const port = await freePort();
  const base = 'http://127.0.0.1:' + port + '/api/';
  const child = spawn(process.execPath, ['scripts/' + script + '.mjs'], {
    stdio: 'inherit',
    env: {
      ...process.env,
      DEMO_HOST: '127.0.0.1',
      DEMO_PORT: String(port),
      VITE_PUBLIC_DEMO: '1',
      CRM67_DATABASE_URL: 'invalid',
      CRM67_OWNER_PASSWORD_FILE: '/nonexistent',
    },
  });
  const exited = once(child, 'exit');
  try {
    for (let i = 0; i < 600; i++) {
      assert.equal(child.exitCode, null);
      const response = await fetch(base + 'status').catch(() => null);
      if (response) {
        assert.deepEqual(await response.json(), { setup: false, database: 'postgresql' });
        break;
      }
      await delay(100);
    }
    for (const path of ['tasks', 'deals', 'files']) {
      const data = await (await fetch(base + path)).json();
      assert.ok((data.items ?? data).length > 0);
    }
    const response = await fetch(base + 'companies', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name: 'Test' }),
    });
    assert.equal(response.status, script === 'demo' ? 200 : 405);
  } finally {
    child.kill();
    assert.equal((await exited)[0], 0);
  }
}
