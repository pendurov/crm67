// CRM 67 — изменённая версия today CRM, 2027-01-02.
import { chromium, expect } from '@playwright/test';
import { demo } from './lib/pg-demo.mjs';
import { readFileSync } from 'node:fs';
const { base, cookie, stop } = await demo('Владелец');
let browser, page;
try {
  browser = await chromium.launch({ channel: process.env.CI ? undefined : 'chrome' });
  page = await browser.newPage({ viewport: { width: 1440, height: 960 }, locale: 'ru-RU' });
  const [name, value] = cookie.split('=');
  await page.context().addCookies([{ name, value, url: base }]);
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.on('request', r => {
    if (/\/api\/(updates|maintenance|backup|restore)\b/.test(r.url())) errors.push(r.url());
  });
  await page.goto(base + '/settings');
  const button = name => page.getByRole('button', { name, exact: true });
  const nav = page.locator('.settings-nav');
  const show = async (folder, item) => {
    const target = nav.getByRole('button', { name: item, exact: true });
    if (!(await target.isVisible())) await nav.getByText(folder, { exact: true }).click();
    await target.click();
  };
  await show('Система', 'О программе');
  const { version } = JSON.parse(readFileSync('package.json', 'utf8'));
  await expect(page.getByText('Версия ' + version, { exact: true })).toBeVisible();
  for (const label of ['Обновления', 'Обслуживание', 'Публичный адрес CRM', 'Диск сервера'])
    await expect(page.getByText(label, { exact: true })).toHaveCount(0);
  await show('Данные', 'Переезд из другой CRM');
  const source = async label => {
    await page.getByLabel('Источник данных').click();
    await page.getByRole('option', { name: label, exact: true }).click();
  };
  await source('ОМА');
  await page.getByLabel('Адрес аккаунта ОМА').fill('https://invalid.example');
  await page.getByLabel('Токен', { exact: true }).fill('test-access-token');
  const refused = page.waitForResponse(r => r.url() === base + '/api/migration/connect');
  await button('Подключиться').click();
  expect((await refused).status()).toBe(400);
  await source('Битрикс24 — экспериментально');
  const hook = page.getByLabel('Адрес входящего вебхука');
  await expect(hook).toHaveValue('');
  await expect(hook).toHaveAttribute('type', 'password');
  await hook.fill('https://invalid.example/rest/7/test/');
  await source('ОМА');
  await expect(page.getByLabel('Токен', { exact: true })).toHaveValue('');
  // Only the remote wizard responses are simulated. The subsequent CSV transfer uses PostgreSQL.
  const remote = {
    id: 7, status: 'connected', accountName: 'Demo', accountUrl: 'https://invalid.example',
    overview: { direct: true, pipelines: [], users: [] },
    settings: { pipelines: [], loose: false, files: 'open', users: {} }, pipelines: [],
  };
  await page.route('**/api/migration/connect', r => r.fulfill({ json: remote }), { times: 1 });
  await page.getByLabel('Адрес аккаунта ОМА').fill(remote.accountUrl);
  await page.getByLabel('Токен', { exact: true }).fill('test-access-token');
  await button('Подключиться').click();
  const directory = page.getByRole('checkbox', { name: /Контакты и компании без сделок/ });
  await expect(directory).not.toBeChecked();
  await expect(button('Построить план')).toBeDisabled();
  await directory.check();
  await expect(page.getByText('без файлов', { exact: true })).toBeVisible();
  await page.getByLabel('Файлы', { exact: true }).click();
  await page.getByText('все', { exact: true }).click();
  await button('Обновить подключение').click();
  const replacement = page.getByLabel('Новый токен', { exact: true });
  await expect(replacement).toHaveAttribute('type', 'password');
  await replacement.fill('replacement-token');
  await page.route('**/api/migration/token', r => r.fulfill({ json: remote }), { times: 1 });
  const renewed = page.waitForRequest(r => r.url() === base + '/api/migration/token');
  await button('Обновить подключение').click();
  expect((await renewed).postDataJSON()).toEqual({ jobId: remote.id, accountUrl: remote.accountUrl, token: 'replacement-token' });
  await expect(replacement).toHaveCount(0);
  await expect(directory).toBeChecked();
  const settings = { pipelines: [], loose: true, files: 'all', users: {} };
  await page.route('**/api/migration/settings', r => r.fulfill({ json: { ...remote, settings } }), { times: 1 });
  const plan = { counts: { deals: 0, contacts: 1, companies: 1, notes: 0, tasks: 0, files: 1, fileBytes: 120 },
    nameConflicts: [], unmappedUsers: [], mergeCount: 0, diskNeeded: 0, diskFree: 0 };
  await page.route('**/api/migration/plan', r => r.fulfill({ json: { ...remote, settings, status: 'planned', plan } }), { times: 1 });
  const saved = page.waitForRequest(r => r.url() === base + '/api/migration/settings');
  await button('Построить план').click();
  expect((await saved).postDataJSON()).toEqual(settings);
  await expect(page.getByText(/Сделок 0, контактов 1, компаний 1, файлов 1/)).toBeVisible();
  await expect(button('Перенести')).toBeEnabled();
  await page.reload();
  await show('Данные', 'Переезд из другой CRM');
  await source('Выгрузка ОМА (CSV)');
  await page.getByLabel('Файл выгрузки').setInputFiles('tests/fixtures/amo-csv/deals.csv');
  await button('Загрузить').click();
  await button('Построить план').click();
  await button('Перенести').click();
  await expect(page.getByText('Переезд закончен', { exact: true })).toBeVisible();
  const report = await page.request.get(base + '/api/migration/report');
  expect((await report.json()).report.totals.deals).toBe(6);
  expect(errors).toEqual([]);
  console.log('CRM 67 settings, direct directory plan and CSV import OK');
} catch (e) {
  if (page) console.error((await page.locator('body').innerText()).slice(-1200));
  throw e;
} finally {
  await browser?.close();
  await stop();
}
