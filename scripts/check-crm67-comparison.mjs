// CRM 67 — изменённая версия today CRM, 2027-01-02.
import process from 'node:process';
import { readFileSync } from 'node:fs';
import { basename } from 'node:path';

const [reference, postgres, ...cases] = process.argv.slice(2);
function load(path) {
  const result = new Map();
  for (const line of readFileSync(path, 'utf8').split('\n').filter(Boolean)) {
    const [file, depth, title, state] = JSON.parse(line);
    if (!result.has(file)) result.set(file, []);
    result.get(file).push([depth, title, state]);
  }
  return result;
}
const a = load(reference);
const b = load(postgres);
const passed = tests => tests.filter(t => t[2] === 'pass').length;
let ok = 0;
console.log('Файл | Оригинал | PostgreSQL | Результат');
for (const path of cases) {
  const file = basename(path);
  const old = a.get(file) ?? [];
  const pg = b.get(file) ?? [];
  const same = old.length && JSON.stringify(old) === JSON.stringify(pg);
  const status =
    !old.length || !pg.length
      ? 'нет результата'
      : passed(old) !== old.length
        ? 'проверить эталон'
        : same
          ? 'совпало'
          : 'расхождение';
  if (status === 'совпало') ok++;
  console.log([file, passed(old) + '/' + old.length, passed(pg) + '/' + pg.length, status].join(' | '));
}
console.log('Полностью совпали ' + ok + ' из ' + cases.length + ' файлов');
if (!cases.length || ok !== cases.length) process.exitCode = 1;
