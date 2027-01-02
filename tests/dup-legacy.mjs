// CRM 67 — изменённая версия today CRM, 2027-01-02.
// Накопленные дубли для тестов: такие лежат в базе с тех пор, когда защиты от дублей ещё не было (их склеивают
// слиянием). Проверочные триггеры на время снимаются, ключи новой записи пишутся как обычно, потом защита ставится заново.
const CHECKS = [
  'dup_contacts_insert',
  'dup_contacts_update',
  'dup_companies_insert',
  'dup_companies_update',
  'dup_inn_insert',
  'dup_inn_update',
];

// снять проверки до конца теста: для тестов прав, где заготовки нарочно повторяют один телефон-метку во многих записях
export function dropDuplicateChecks(db) {
  // PostgreSQL checks duplicates in the write service. Direct fixture inserts already bypass it.
  if (db.plans) return;
  for (const name of CHECKS) db.exec(`DROP TRIGGER IF EXISTS ${name}`);
}

// запись внутри write не видит прежних ключей (ни триггер, ни проверка маршрута): ключи прячутся и потом возвращаются
export async function legacyDuplicates(db, write) {
  if (db.plans) {
    // Fixture statements use separate psql sessions, all confined to the same disposable database.
    db.exec('BEGIN; CREATE TABLE legacy_keys AS TABLE entity_keys; DELETE FROM entity_keys; COMMIT');
    try {
      return await write();
    } finally {
      db.exec('BEGIN; INSERT INTO entity_keys SELECT * FROM legacy_keys; DROP TABLE legacy_keys; COMMIT');
    }
  }
  const checks = db
    .prepare("SELECT sql FROM sqlite_master WHERE type='trigger' AND name IN (SELECT value FROM json_each(?))")
    .pluck()
    .all(JSON.stringify(CHECKS));
  dropDuplicateChecks(db);
  db.exec('CREATE TEMP TABLE IF NOT EXISTS legacy_keys AS SELECT * FROM entity_keys WHERE 0');
  db.exec('INSERT INTO legacy_keys SELECT * FROM entity_keys; DELETE FROM entity_keys');
  try {
    return await write();
  } finally {
    db.exec('INSERT INTO entity_keys SELECT * FROM legacy_keys; DELETE FROM legacy_keys');
    for (const sql of checks) db.exec(sql);
  }
}
