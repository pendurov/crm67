// CRM 67 — изменённая версия today CRM, 2027-01-02.
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { randomUUID } from 'node:crypto';

// Only for the disposable, socket-only cluster created by the comparison script.
// Translate fixture SQL only. HTTP calls, expected values and assertions stay untouched.
export function postgresFixture(env) {
  if (!env.PGHOST?.startsWith('/tmp/crm67-pg.') || env.PGUSER !== 'crm67_test')
    throw Error('Expected disposable PostgreSQL');
  if (env.TODAY_CRM_WEBHOOK_ALLOWED_HOSTS === '127.0.0.1') env.CRM67_WEBHOOKS = '1';
  const name = 'case_' + randomUUID().replaceAll('-', '');
  execFileSync('createdb', [name], { env });
  env.CRM67_DATABASE_URL = `postgres://crm67_test@localhost/${name}?host=${env.PGHOST}`;
  if (env.TODAY_CRM_SQL_TRACE) {
    execFileSync('psql', ['-XAtq', '-v', 'ON_ERROR_STOP=1', '-d', name], {
      env,
      input: `ALTER DATABASE ${name} SET session_preload_libraries='auto_explain';
       ALTER DATABASE ${name} SET auto_explain.log_min_duration=0;
       ALTER DATABASE ${name} SET auto_explain.log_format='json';`,
    });
  }
  function plans() {
    const log = readFileSync(env.PGHOST + '/plans.json', 'utf8');
    return log
      .split('\n')
      .slice(0, -1)
      .map(line => JSON.parse(line))
      .filter(row => row.dbname === name && row.message?.includes('plan:\n'))
      .map(row => JSON.parse(row.message.split('plan:\n')[1]));
  }
  function prepare(sql) {
    let scalar = false;
    function query(values, write = false) {
      let i = 0;
      const params = [];
      let statement = sql
        .trim()
        .replace(/;$/, '')
        .replace(/(\w+\.\w+|name) COLLATE NOCASE/gi, 'crm67_lower($1)')
        .replace(
          'PRAGMA table_info(users)',
          "SELECT column_name AS name FROM information_schema.columns WHERE table_schema='public' AND table_name='users'",
        )
        .replaceAll("json_extract(payload_json,'$.id')", "(payload_json->>'id')::bigint")
        .replaceAll(
          "json_insert(rights_json,'$[#]','contacts.delete')",
          "rights_json || jsonb_build_array('contacts.delete')",
        )
        .replaceAll("datetime('now')", 'now()')
        .replaceAll("datetime('now',?)", "to_char((now()+?::interval) AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')")
        .replaceAll(/datetime\('now','(-?\d+ (?:days?|hours?|seconds?))'\)/g, "now()+interval '$1'")
        .replaceAll('SELECT 1+max(coalesce(', 'SELECT 1+greatest(coalesce(')
        .replaceAll('SELECT value FROM json_each(?)', 'SELECT jsonb_array_elements_text(?::jsonb)::bigint')
        .replaceAll('?', () => {
          const value = values[i++];
          if (value == null) return 'NULL';
          params.push('-v', 'v' + i + '=' + value);
          return `:'v${i}'`;
        });
      if (i !== values.length) throw Error('Parameter mismatch: ' + sql);
      if (/^SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'/i.test(statement)) {
        const sessions = statement.includes("name!='sessions'") ? " AND tablename!='sessions'" : '';
        statement = "SELECT tablename AS name FROM pg_tables WHERE schemaname='public'" + sessions;
      }
      if (/^INSERT (OR IGNORE )?INTO deal_contacts\b/i.test(statement)) {
        // The PostgreSQL trigger already links the deal's primary contact.
        statement = statement.replace('OR IGNORE ', '') + ' ON CONFLICT DO NOTHING';
      }
      if (/^INSERT OR REPLACE INTO tag_colors/i.test(statement))
        statement = statement.replace('OR REPLACE ', '') + ' ON CONFLICT(tag_key) DO UPDATE SET color=excluded.color';
      statement = statement.replace(
        /^(INSERT INTO api_keys\s*\((?![^)]*\bkind\b)[^)]*)\)\s*VALUES\s*\((.*)\)$/is,
        "$1,kind) VALUES ($2,'integration')",
      );
      const identity = /^insert into (roles|companies|contacts|deals)\s*\(id,/i.exec(statement)?.[1];
      const insert = /^insert into (\w+)/i.exec(statement);
      if (insert && !/ returning /i.test(statement)) statement += ' RETURNING to_jsonb(' + insert[1] + ")->'id' AS id";
      if (!write || insert)
        statement = 'WITH result AS (' + statement + ") SELECT coalesce(json_agg(result),'[]') FROM result";
      const output = execFileSync('psql', ['-XAtq', '-v', 'ON_ERROR_STOP=1', '-d', name, ...params], {
        env,
        input: statement + ';',
        encoding: 'utf8',
      });
      if (identity)
        prepare(
          "SELECT setval(pg_get_serial_sequence('" +
            identity +
            "','id'),greatest(max(id),coalesce(pg_sequence_last_value(pg_get_serial_sequence('" +
            identity +
            "','id')::regclass),1))) FROM " +
            identity,
        ).get();
      if (write) return { lastInsertRowid: insert ? JSON.parse(output)[0]?.id : undefined };
      const rows = JSON.parse(output);
      return scalar ? rows.map(r => Object.values(r)[0]) : rows;
    }
    return {
      pluck() {
        scalar = true;
        return this;
      },
      all(...args) {
        return query(args);
      },
      get(...args) {
        return query(args)[0];
      },
      run(...args) {
        return query(args, true);
      },
    };
  }
  return { prepare, plans, exec: sql => prepare(sql).run() };
}
