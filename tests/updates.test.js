// CRM 67 — изменённая версия today CRM, 2027-01-01. Проверки эталонного сервера.
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { ADMIN_LOGIN, cookieClient, openServer } from './api-harness.mjs';

const pkg = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
const bump = v =>
  v
    .split('.')
    .map((n, i) => (i === 1 ? Number(n) + 1 : i === 2 ? 0 : n))
    .join('.');

// CRM с такой лентой выпусков и папкой обновлятора; вход — владелец
async function crmWith(env) {
  const { base } = await openServer('updates', { TODAY_CRM_UPDATER_DIR: '', ...env });
  const call = cookieClient(base);
  await call('/setup', 'POST', { name: 'Админ', ...ADMIN_LOGIN });
  return call;
}

test('лента выключена или не https: выпуска нет, обновить нельзя', async () => {
  const off = await crmWith({ TODAY_CRM_UPDATE_FEED: 'off' });
  assert.equal((await off('/updates/check', 'POST', {})).feed, false);
  // обновлятора нет — заявка не принимается
  await off('/updates/install', 'POST', { version: bump(pkg.version) }, 400);
  // облако: версию меняет сервис, компании проверять нечего
  const cloud = await crmWith({ TODAY_CRM_UPDATE_FEED: 'cloud' });
  const managed = await cloud('/updates/check', 'POST', {});
  assert.deepEqual([managed.feed, managed.managed, managed.error], [false, true, '']);
  assert.equal((await off('/updates')).managed, false);
  const plain = await crmWith({ TODAY_CRM_UPDATE_FEED: 'http://plain.example/feed' });
  assert.match((await plain('/updates/check', 'POST', {})).error, /https/);
});

test('лента, красная цифра до открытия раздела и заявка на обновление', async t => {
  const dir = mkdtempSync(join(tmpdir(), 'today-crm-updates-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const next = bump(pkg.version);
  const feed = join(dir, 'feed.json'),
    shared = join(dir, 'updater');
  writeFileSync(feed, JSON.stringify({ tag_name: `v${next}`, name: 'Выпуск', body: 'Что нового' }));
  const call = await crmWith({ TODAY_CRM_UPDATE_FEED: `file:${feed}`, TODAY_CRM_UPDATER_DIR: shared });
  const check = await call('/updates/check', 'POST', {});
  assert.equal(check.latest.version, next);
  assert.equal(check.available, true);
  assert.equal(check.current.version, pkg.version);
  assert.deepEqual(await call('/updates/badge'), { due: true, available: true, version: next });
  await call('/updates/seen', 'POST', {});
  // раздел открыли: сам он больше не открывается, а значок держится, пока версия не установлена
  assert.deepEqual(await call('/updates/badge'), { due: false, available: true, version: next });

  const install = (version, status) => call('/updates/install', 'POST', { version }, status);
  // обновлятор не запущен (нет пульса)
  mkdirSync(shared);
  await install(next, 503);
  writeFileSync(join(shared, 'heartbeat.json'), JSON.stringify({ at: new Date().toISOString() }));
  await install('9.9.9', 409);
  assert.ok(!existsSync(join(shared, 'request.json')));
  const { request, updater } = await install(`v${next}`, 202);
  assert.deepEqual([request.version, request.from_version, request.requested_by], [next, pkg.version, 'Админ']);
  assert.deepEqual(JSON.parse(readFileSync(join(shared, 'request.json'), 'utf8')), request);
  assert.ok(updater.pending);
  assert.match((await install(next, 409)).error, /уже идёт/);
});
