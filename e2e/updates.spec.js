// CRM 67 — изменённая версия today CRM, 2027-01-02.
import { test, expect, openSettingsSection } from './fixtures.js';
import { WIDE } from './board.js';

test('управляемое приложение показывает версию без проверки обновлений', async ({ page }) => {
  await page.setViewportSize(WIDE);
  const calls = [];
  page.on('request', request => {
    if (/\/api\/(updates|maintenance|backup|restore)\b/.test(request.url())) calls.push(request.url());
  });
  await page.goto('/settings');
  await openSettingsSection(page, 'О программе');
  await expect(page.getByText(/^Версия \d+\.\d+\.\d+/)).toBeVisible();
  for (const name of ['Обновления', 'Обслуживание', 'Публичный адрес CRM', 'Диск сервера']) {
    await expect(page.getByText(name, { exact: true })).toHaveCount(0);
  }
  expect(calls).toEqual([]);
});
