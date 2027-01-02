#!/usr/bin/env bash
# CRM 67 — изменённая версия today CRM, 2027-01-01.
# Test in a disposable cluster with a private Unix socket and no TCP listener.
set -euo pipefail
cd "$(dirname "$0")/../rust"
deps=$(cargo tree --locked --workspace -e normal,build --prefix none)
if grep -Ei '^(rusqlite|libsqlite3-sys|sqlx-sqlite) ' <<<"$deps"; then
    echo "SQLite found in the default runtime dependency tree" >&2
    exit 1
fi
bin="${CARGO_TARGET_DIR:-target}/debug/crm67-pg"
tmp=$(mktemp -d /tmp/crm67-pg.XXXXXXXX)
cleanup() {
    if [[ -f "$tmp/db/postmaster.pid" ]]; then
        pg_ctl -D "$tmp/db" -m fast -w stop >/dev/null || return 1
    fi
    rm -r -- "$tmp"
}
trap cleanup EXIT
unset PGHOSTADDR PGSERVICE PGOPTIONS CRM67_OWNER_EMAIL CRM67_OWNER_PASSWORD_FILE CRM67_IMPORTED_TEST_URL
unset UPLOAD_DIR COOKIE_SECURE CRM67_IDLE_RULES
export PGHOST="$tmp" PGUSER=crm67_test PGPORT=5432 PGDATABASE=postgres
initdb -U "$PGUSER" -A trust -E UTF8 --no-locale -D "$tmp/db" >/dev/null
pg_ctl -D "$tmp/db" -o "-h '' -k $tmp -p $PGPORT" -l "$tmp/server.log" -w start >/dev/null
export CRM67_DATABASE_URL="postgres://$PGUSER@localhost/postgres?host=$tmp"
sql() { psql -XAtq -v ON_ERROR_STOP=1 -c "$1"; }
test_runtime() {
    createdb direct_test
    mkdir "$tmp/direct-uploads"
    UPLOAD_DIR="$tmp/direct-uploads" CRM67_DIRECT_TEST_URL="postgres://$PGUSER@localhost/direct_test?host=$tmp" cargo test --locked -p crm-server --bin today-crm-server direct_postgres -- --ignored
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM deals d JOIN contacts c ON c.id=d.contact_id JOIN notes n ON n.deal_id=d.id JOIN tasks t ON t.deal_id=d.id WHERE d.name='Remote order' AND d.price=999 AND c.name='Remote customer' AND n.body='Remote note' AND t.title='Call back' AND t.due_at IS NOT NULL") == 1 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM deals d JOIN deal_contacts dc ON dc.deal_id=d.id WHERE d.name='Remote order'") == 2 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM access_activity WHERE event LIKE '%(перенос из ОМА)' AND target_name='Manager'") == 1 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM user_pipelines p JOIN users u ON u.id=p.user_id WHERE u.name='Manager'") == 0 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM crm67_csv_source") == 0 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT string_agg(h.to_stage_name,',' ORDER BY h.id) FROM deal_stage_history h JOIN deals d ON h.deal_id=d.id WHERE d.name='Remote order' AND extract(epoch FROM d.updated_at)=1700000099") == Initial,Won,Initial ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM deals d JOIN contacts c ON c.id=d.contact_id JOIN notes n ON n.deal_id=d.id JOIN tasks t ON t.deal_id=d.id JOIN custom_field_values v ON v.entity_id=d.id JOIN custom_fields f ON v.field_id=f.id WHERE d.name='Bitrix lead' AND c.name='Ирина' AND n.body='Bitrix comment' AND t.title='Bitrix task' AND f.name='Сумма Битрикс24' AND v.value='321'") == 1 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM deals WHERE name='Converted'") == 0 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM contacts c JOIN companies f ON c.company_id=f.id WHERE c.name='Directory customer' AND f.name='Directory company'") == 1 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM contacts WHERE name='Keep original'") == 0 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM entity_notes n JOIN contacts c ON c.id=n.entity_id JOIN tasks t ON t.contact_id=c.id WHERE n.entity_type='contact' AND n.body='Customer note' AND extract(epoch FROM n.created_at)=1700000000 AND t.title='Meet' AND t.task_type='Встреча' AND t.duration_minutes=30") == 1 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM entity_notes n JOIN companies c ON c.id=n.entity_id JOIN tasks t ON t.company_id=c.id WHERE n.entity_type='company' AND n.body='Company note' AND t.title='Review' AND t.all_day=1 AND t.duration_minutes=0") == 1 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM contacts c JOIN companies f ON c.company_id=f.id JOIN entity_notes n ON n.entity_id=c.id AND n.entity_type='contact' WHERE c.name='B24 contact' AND f.name='B24 company' AND n.body='B24 contact note'") == 1 ]]
    local imported
    imported=$(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT stored_name FROM attachments a JOIN contacts c ON a.entity_type='contact' AND c.id=a.entity_id WHERE c.name='Directory customer' AND a.filename='invoice.txt' AND a.byte_size=12")
    [[ "$imported" =~ ^[0-9a-f]{48}$ && $(cat "$tmp/direct-uploads/$imported") == invoice-body ]]
    [[ $(find "$tmp/direct-uploads" -type f | wc -l) -eq 1 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM users u JOIN roles r ON r.id=u.role_id JOIN tasks t ON t.owner_id=u.id WHERE t.title='Call back' AND u.email='new-agent@test.example' AND r.builtin='manager' AND u.password_hash<>''") == 1 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM access_activity WHERE target_name='New Agent' AND event LIKE '%добавлен в CRM%'") == 1 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM notes n JOIN users u ON n.user_id=u.id WHERE n.body='Remote note' AND u.email='new-agent@test.example' AND extract(epoch FROM n.created_at)=1700000000") == 1 ]]
    [[ $(psql -XAtq -d direct_test -v ON_ERROR_STOP=1 -c "SELECT count(*) FROM deal_communications c JOIN users u ON u.id=c.user_id JOIN deals d ON c.deal_id=d.id WHERE d.name='Remote order' AND c.seen_at=c.created_at AND ((c.kind='call' AND c.direction='incoming' AND c.duration_sec=42 AND c.created_at='2023-11-14 22:13:21' AND u.name='New Agent') OR (c.kind='email' AND c.direction='outgoing' AND c.subject='Quote' AND c.body='Quote attached' AND c.created_at='2023-11-14 22:13:22' AND u.name='Manager'))") == 2 ]]
    createdb signal_test
    CRM67_TEST_SERVER_URL="postgres://$PGUSER@localhost/signal_test?host=$tmp" cargo test --locked -p crm-server --test server -- --include-ignored
    createdb http_test
    export CRM67_DATABASE_URL="postgres://$PGUSER@localhost/http_test?host=$tmp"
    cargo build --locked -q -p crm-server
    POSTGRES_USER="$PGUSER" CRM67_PG_PASSWORD=1234567890abcdef1234567890abcdef sh ../deploy/crm67-init.sh
    [[ $(sql "SELECT rolsuper OR rolcreatedb OR rolcreaterole FROM pg_roles WHERE rolname='crm67'") == f ]]
    python3 ../scripts/test-crm67-http.py "$(dirname "$bin")/today-crm-server" "postgres://crm67@localhost/crm67?host=$tmp"
    # Friday evening to Monday morning, two full weeks plus one hour, overnight.
    local seconds
    seconds=$(psql -XAtq -d http_test -v ON_ERROR_STOP=1 <<'SQL'
WITH wk AS (SELECT '{"work_days":[1,2,3,4,5],"work_start":"10:00","work_end":"19:00"}'::jsonb s)
SELECT crm67_business_seconds('2025-01-03 18:00+03','2025-01-06 11:00+03',s),
       crm67_business_seconds('2025-01-06 10:00+03','2025-01-20 11:00+03',s),
       crm67_business_seconds('2025-01-06 19:00+03','2025-01-07 09:00+03',s) FROM wk;
SQL
    )
    [[ "$seconds" == '7200|327600|0' ]]
}
if [[ ${1:-} == --runtime-only ]]; then
    test_runtime
    exit 0
fi
cargo build --locked -q -p crm67-pg --features import
"$bin" migrate
"$bin" migrate
[[ $(sql 'SELECT count(*) FROM _sqlx_migrations') == 19 ]]
src="$tmp/fixture.db"
sqlite3 -bail "$src" <<'SQL'
.read crates/crm-core/src/schema/base.sql
CREATE TABLE pipeline_groups(id INTEGER PRIMARY KEY,name TEXT NOT NULL,sort_order INTEGER NOT NULL DEFAULT 0);
ALTER TABLE pipelines ADD COLUMN group_id INTEGER REFERENCES pipeline_groups(id);
ALTER TABLE pipelines ADD COLUMN archived_at TEXT;
INSERT INTO pipeline_groups(id,name) VALUES(20,'Команда');
INSERT INTO pipelines(id,name,group_id,archived_at) VALUES(30,'Продажи',20,'2026-12-15 13:30:00');
INSERT INTO stages(id,pipeline_id,name,kind) VALUES(40,999,'Готово','won');
SQL
if "$bin" import-pipelines "$src" 2>"$tmp/error"; then exit 1; fi
grep -q '23503' "$tmp/error"
[[ $(sql 'SELECT (SELECT count(*) FROM pipelines) + (SELECT count(*) FROM pipeline_groups)') == 0 ]]
sqlite3 "$src" 'UPDATE stages SET pipeline_id=30'
before=$(cksum "$src")
"$bin" import-pipelines "$src"
[[ $(cksum "$src") == "$before" ]]
if "$bin" import-pipelines "$src" 2>"$tmp/error"; then exit 1; fi
grep -q 'уже содержат' "$tmp/error"
"$bin" init
[[ $(sql "SELECT g.name,p.name,s.kind,s.id,p.archived_at AT TIME ZONE 'UTC' FROM stages s JOIN pipelines p ON s.pipeline_id=p.id JOIN pipeline_groups g ON p.group_id=g.id") == 'Команда|Продажи|won|40|2026-12-15 13:30:00' ]]
[[ $(sql "INSERT INTO stages(pipeline_id,name) VALUES (30,'Ещё') RETURNING id") == 41 ]]
createdb fresh
export PGDATABASE=fresh CRM67_DATABASE_URL="postgres://$PGUSER@localhost/fresh?host=$tmp"
"$bin" init
"$bin" init
[[ $(sql "SELECT count(*), count(*) FILTER (WHERE kind='active'),count(*) FILTER (WHERE kind='won'),count(*) FILTER (WHERE kind='lost') FROM stages") == '10|8|1|1' ]]
createdb access_test
export CRM67_TEST_FRESH="$CRM67_DATABASE_URL" CRM67_TEST_FIXTURE="$tmp/access.db"
export CRM67_TEST_URL="postgres://$PGUSER@localhost/access_test?host=$tmp"
cargo test --locked -p crm67-pg --features parity --test access -- --ignored
createdb cli_test
export PGDATABASE=cli_test CRM67_DATABASE_URL="postgres://$PGUSER@localhost/cli_test?host=$tmp"
"$bin" import-access "$tmp/access.db"
printf '%s\n' 'test credential' | "$bin" check-login u2@example.test
[[ $(sql 'SELECT count(*) FROM sessions') == 5 ]]
createdb owner_test
export PGDATABASE=owner_test CRM67_DATABASE_URL="postgres://$PGUSER@localhost/owner_test?host=$tmp"
printf '%s\n' 'example test owner' | "$bin" setup-owner Owner owner@example.test
printf '%s\n' 'example test owner' | "$bin" check-login owner@example.test
[[ $(sql 'SELECT count(*) FROM sessions') == 0 ]]
createdb sales_test
export CRM67_SALES_FIXTURE="$tmp/sales.db"
export CRM67_SALES_URL="postgres://$PGUSER@localhost/sales_test?host=$tmp"
cargo test --locked -p crm67-pg --features parity --test sales -- --ignored
createdb sales_cli
export PGDATABASE=sales_cli CRM67_DATABASE_URL="postgres://$PGUSER@localhost/sales_cli?host=$tmp"
"$bin" import-sales "$tmp/sales.db"
[[ $(sql "SELECT count(*),sum(price) FROM deals") == '4|620' ]]
createdb full_cli
export PGDATABASE=full_cli CRM67_DATABASE_URL="postgres://$PGUSER@localhost/full_cli?host=$tmp"
sqlite3 -bail "$tmp/sales.db" "ATTACH DATABASE '$tmp/access.db' AS auth_fixture;
    UPDATE users SET password_hash=(SELECT password_hash FROM auth_fixture.users WHERE id=2) WHERE id=1;"
sqlite3 -bail "$tmp/sales.db" <<'SQL'
INSERT INTO attachments(id,entity_type,entity_id,user_id,filename,mime_type,byte_size,stored_name)
    VALUES(42,'deal',1,1,'original.txt','text/plain',8,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');
INSERT INTO message_templates(id,name,text) VALUES(88,'Test','Text');
DELETE FROM message_templates;
INSERT INTO tasks(id,title,deal_id,owner_id,due_at) VALUES(70,'Call',1,2,'2027-01-02 10:00:00');
UPDATE tasks SET attachments_json='[42]' WHERE id=70;
INSERT INTO task_checklist_items(id,task_id,text,sort_order) VALUES(99,70,'Check',1);
INSERT INTO inbox_leads(id,pipeline_id,title) VALUES(50,1,'Lead');
INSERT INTO deal_communications(id,deal_id,kind,direction,body) VALUES(51,1,'call','incoming','Message');
WITH RECURSIVE seq(i) AS (VALUES(52) UNION ALL SELECT i+1 FROM seq WHERE i<310)
INSERT INTO deal_communications(id,deal_id,kind,direction,body) SELECT i,1,'call','incoming','Batch' FROM seq;
UPDATE deal_communications SET reply_to_id=310 WHERE id=51;
INSERT INTO report_prefs(user_id,state_json) VALUES(2,'{"test":1}');
SQL
sqlite3 "$tmp/sales.db" 'UPDATE task_checklist_items SET task_id=1000'
if "$bin" import-all "$tmp/sales.db" 2>"$tmp/error"; then exit 1; fi
grep -q '23503' "$tmp/error"
[[ $(sql 'SELECT (SELECT count(*) FROM users)+(SELECT count(*) FROM tasks)') == 0 ]]
sqlite3 "$tmp/sales.db" 'UPDATE task_checklist_items SET task_id=70'
before=$(cksum "$tmp/sales.db")
"$bin" import-all "$tmp/sales.db"
[[ $(cksum "$tmp/sales.db") == "$before" ]]
[[ $(sql "SELECT t.title,c.text FROM tasks t JOIN task_checklist_items c ON t.id=c.task_id") == 'Call|Check' ]]
[[ $(sql "INSERT INTO tasks(title) VALUES('Next') RETURNING id") == 71 ]]
[[ $(sql "SELECT state_json->>'test' FROM report_prefs") == 1 ]]
[[ $(sql "SELECT body FROM deal_communications WHERE id=51 AND reply_to_id=310") == Message ]]
[[ $(sql "INSERT INTO message_templates(name,text) VALUES('Test','Text') RETURNING id") == 89 ]]
[[ $(sql "SELECT title FROM inbox_leads") == Lead ]]
if "$bin" import-all "$tmp/sales.db" 2>"$tmp/error"; then exit 1; fi
export CRM67_IMPORTED_TEST_URL="$CRM67_DATABASE_URL"
test_runtime
(
    export PGDATABASE=full_cli CRM67_DATABASE_URL="$CRM67_IMPORTED_TEST_URL"
    server="$(dirname "$bin")/today-crm-server"
    export UPLOAD_DIR="$tmp/backup-src/uploads"
    mkdir -p "$UPLOAD_DIR"
    printf 'attachment' > "$UPLOAD_DIR/example"
    printf 'original' > "$UPLOAD_DIR/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    archive=$("$server" backup create "$tmp/copies")
    "$server" backup verify "$archive"
    printf 'bad' > "$archive/uploads/example"
    if "$server" backup verify "$archive" 2>"$tmp/error"; then exit 1; fi
    grep -q 'Контрольные суммы' "$tmp/error"
    printf 'attachment' > "$archive/uploads/example"
    export UPLOAD_DIR="$tmp/recovered/uploads"
    if "$server" backup restore "$archive" 2>"$tmp/error"; then exit 1; fi
    grep -q 'пустая база' "$tmp/error"
    createdb restored
    export CRM67_DATABASE_URL="postgres://$PGUSER@localhost/restored?host=$tmp"
    "$server" backup restore "$archive"
    cmp "$UPLOAD_DIR/example" "$tmp/backup-src/uploads/example"
    [[ $(PGDATABASE=restored sql 'SELECT count(*) FROM users') == $(sql 'SELECT count(*) FROM users') ]]
    [[ $(PGDATABASE=restored sql 'SELECT count(*) FROM stages') == $(sql 'SELECT count(*) FROM stages') ]]
    [[ $(PGDATABASE=restored sql 'SELECT price FROM deals WHERE id=1') == 4321 ]]
    printf '%s\n' 'test credential' | "$bin" check-login u1@example.test
    echo "CRM 67 PostgreSQL backup and restore OK"
)
echo 'CRM 67 PostgreSQL OK'
