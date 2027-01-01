// CRM 67 — изменённая версия today CRM, 2027-01-01.
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
function serverBinary() {
  const rust = fileURLToPath(new URL('../../rust/', import.meta.url));
  const built = resolve(rust, process.env.CARGO_TARGET_DIR || 'target', 'release/today-crm-server');
  const binary = process.env.TODAY_CRM_SERVER || (existsSync(built) ? built : 'today-crm-server');
  // Reject stale upstream binaries left in PATH or an old build directory.
  const probe = spawnSync(binary, ['--help'], { encoding: 'utf8', timeout: 5000 });
  if (probe.status !== 0 || !probe.stdout.startsWith('CRM 67 PostgreSQL')) {
    throw new Error('Соберите сервер CRM 67 командой node scripts/crm.mjs --build');
  }
  return binary;
}

export { serverBinary };
