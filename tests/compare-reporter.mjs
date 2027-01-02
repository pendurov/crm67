// CRM 67 — изменённая версия today CRM, 2027-01-02.
// Only test names and verdicts are persisted. Assertion messages can contain test credentials.
import { basename } from 'node:path';

export default async function* results(events) {
  for await (const { type, data } of events) {
    if (type !== 'test:pass' && type !== 'test:fail') continue;
    const file = basename(data.file ?? data.name);
    const state = data.skip ? 'skip' : data.todo ? 'todo' : type.slice(5);
    yield JSON.stringify([file, data.nesting, data.name, state]) + '\n';
  }
}
