// CRM 67 — изменённая версия today CRM, 2027-01-01.
import { createServer } from 'node:http';
import { demo } from './lib/pg-demo.mjs';
// гость-администратор допустим только в образе демо (собран с VITE_PUBLIC_DEMO=1, условие проверки безопасности):
// в боевой сборке этот скрипт не запускается и ничего не создаёт
if (process.env.VITE_PUBLIC_DEMO !== '1') {
  console.error('public-demo.mjs запускается только в образе демо (VITE_PUBLIC_DEMO=1)');
  process.exit(1);
}

const crm = await demo('Гость демо');
const { base, cookie } = crm;
// предел запросов: на адрес 240 в минуту, на всё демо 3000 в минуту (Caddy на сервере без модуля rate_limit)
const PER_IP = Number(process.env.DEMO_RATE_IP) || 240,
  TOTAL = Number(process.env.DEMO_RATE_TOTAL) || 3000;
let windowStart = Date.now(),
  total = 0,
  perIp = new Map();
const limited = req => {
  const now = Date.now();
  if (now - windowStart > 60000) {
    windowStart = now;
    total = 0;
    perIp = new Map();
  }
  const ip = String(req.headers['x-forwarded-for'] || req.socket.remoteAddress || '')
    .split(',')[0]
    .trim();
  const n = (perIp.get(ip) || 0) + 1;
  perIp.set(ip, n);
  total++;
  return n > PER_IP || total > TOTAL;
};
const send = (res, code, error, extra = {}) => {
  res.writeHead(code, { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'no-store', ...extra });
  res.end(JSON.stringify({ error }));
};
// тот же текст, что у сервера: rust/crates/crm-core/src/records/comms.rs
const DEMO_OFF = 'В демо звонки и отправка выключены';
const COMMS_ACTION = /^\/api\/deals\/\d+\/(call|messages|communications\/\d+\/retry)$/;
const proxy = createServer(async (req, res) => {
  try {
    if (limited(req)) return send(res, 429, 'Слишком много запросов, подождите минуту', { 'Retry-After': '60' });
    // «Позвонить», «Написать», «Повторить»: сервер отвечает 403 с текстом демо сам, но тело
    // запроса прослойка не пропускает, поэтому тот же ответ даёт она
    if (req.method === 'POST' && COMMS_ACTION.test(req.url.split('?')[0])) {
      req.resume();
      return send(res, 403, DEMO_OFF);
    }
    if (!['GET', 'HEAD'].includes(req.method))
      return send(res, 405, 'Демо доступно только для просмотра', { Allow: 'GET, HEAD' });
    if (Number(req.headers['content-length'] || 0) > 0) return send(res, 413, 'Тело запроса не поддерживается');
    if (/^\/api\/(v1|v4)\//.test(req.url)) return send(res, 404, 'Внешний API в демо выключен');
    req.resume();
    const headers = { Cookie: cookie };
    for (const key of ['accept', 'range', 'if-none-match']) if (req.headers[key]) headers[key] = req.headers[key];
    const response = await fetch(base + req.url, { method: req.method, headers, redirect: 'manual' });
    res.statusCode = response.status;
    for (const key of [
      'content-type',
      'cache-control',
      'content-disposition',
      'content-range',
      'content-security-policy',
      'x-content-type-options',
      'referrer-policy',
      'etag',
      'location',
    ]) {
      const value = response.headers.get(key);
      if (value) res.setHeader(key, value);
    }
    res.setHeader('X-Robots-Tag', 'noindex, nofollow');
    res.end(req.method === 'HEAD' ? undefined : Buffer.from(await response.arrayBuffer()));
  } catch {
    res.statusCode = 502;
    res.end('Ошибка демо-сервера');
  }
});
const port = Number(process.env.DEMO_PORT) || 3001;
proxy.listen(port, process.env.DEMO_HOST || '0.0.0.0', () =>
  console.log(`today CRM демо: порт ${port}, только просмотр, вымышленные данные`),
);
for (const signal of ['SIGINT', 'SIGTERM'])
  process.once(signal, async () => {
    proxy.close();
    await crm.stop();
    process.exit(0);
  });
