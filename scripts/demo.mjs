// CRM 67 — изменённая версия today CRM, 2027-01-01.
import { createServer } from 'node:http';
import { demo } from './lib/pg-demo.mjs';
const { base: innerUrl, cookie: session, stop: closeInner } = await demo('Демо администратор');
// ---------- прокси наружу ----------

const jsonHead = { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'no-store' };
const MAX_BODY = 16 * 1024 * 1024;
const READ_METHODS = ['GET', 'HEAD'];
const FORWARD_REQUEST_HEADERS = ['x-file-name', 'x-file-type', 'range', 'authorization', 'idempotency-key'];
const FORWARD_RESPONSE_HEADERS = ['content-type', 'cache-control', 'content-disposition', 'content-range'];

async function readBody(req) {
  const parts = [];
  let size = 0;
  for await (const part of req) {
    size += part.length;
    if (size > MAX_BODY) return null;
    parts.push(part);
  }
  return parts.length ? Buffer.concat(parts) : undefined;
}

// отказ прокси JSON-ответом
const refuse = (res, status, error, extraHead = {}) =>
  res.writeHead(status, { ...jsonHead, ...extraHead }).end(JSON.stringify({ error }));

// каждый запрос уходит во внутренний сервер с сессией администратора; наружу — только нужные заголовки ответа
async function forward(req, res) {
  res.setHeader('X-Content-Type-Options', 'nosniff');
  res.setHeader('Referrer-Policy', 'strict-origin-when-cross-origin');
  const reading = READ_METHODS.includes(req.method);
  if (process.env.PUBLIC_DEMO_READ_ONLY === '1' && !reading)
    return refuse(res, 405, 'Публичное демо доступно только для просмотра', { Allow: 'GET, HEAD' });
  if (reading && Number(req.headers['content-length'] || 0) > 0)
    return refuse(res, 413, 'Тело запроса не поддерживается');
  if (reading) req.resume();
  const body = reading ? undefined : await readBody(req);
  if (body === null) return res.writeHead(413).end();
  const headers = { 'Content-Type': req.headers['content-type'] || 'application/json', Cookie: session };
  for (const key of FORWARD_REQUEST_HEADERS) if (req.headers[key]) headers[key] = req.headers[key];
  const reply = await fetch(innerUrl + req.url, {
    method: req.method,
    headers,
    body,
    duplex: body ? 'half' : undefined,
  });
  res.statusCode = reply.status;
  for (const key of FORWARD_RESPONSE_HEADERS) {
    const value = reply.headers.get(key);
    if (value) res.setHeader(key, value);
  }
  res.end(Buffer.from(await reply.arrayBuffer()));
}

const proxy = createServer((req, res) =>
  forward(req, res).catch(() => {
    res.statusCode = 502;
    res.end('Ошибка демонстрационного сервера');
  }),
);

const port = Number(process.env.DEMO_PORT) || 3002;
const host = process.env.DEMO_HOST || '127.0.0.1';
proxy.listen(port, host, () => console.log(`today CRM, демо: http://${host}:${port} (только вымышленные данные)`));

async function shutdown() {
  proxy.closeAllConnections();
  proxy.close();
  await closeInner();
  process.exit(0);
}
process.once('SIGINT', shutdown);
process.once('SIGTERM', shutdown);
