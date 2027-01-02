#!/usr/bin/env bash
# CRM 67 — изменённая версия today CRM, 2027-01-02.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/rust/target}"
target="$CARGO_TARGET_DIR/debug"
build=(cargo --config profile.dev.package.scrypt.opt-level=3 --config profile.dev.package.salsa20.opt-level=3 build --locked -q -p crm-server)
(cd rust && "${build[@]}")
tmp=$(mktemp -d /tmp/crm67-pg.XXXXXXXX)
cleanup() {
    if [[ -f "$tmp/db/postmaster.pid" ]]; then
        pg_ctl -D "$tmp/db" -m fast -w stop >/dev/null || return 1
    fi
    rm -r -- "$tmp"
}
trap cleanup EXIT
# A parallel Cargo invocation can replace the binary during a long test run.
cp "$target/today-crm-server" "$tmp/postgres-server"
if [[ -n ${CRM67_REFERENCE:-} ]]; then
    reference="$CRM67_REFERENCE"
else
    # Last upstream commit before the fork. Never build the reference from modified CRM 67 sources.
    revision=13e2667a00370dbb7056ef4d8f79451cc7b17f10
    git archive "$revision" rust | tar -x -C "$tmp"
    ref_target="$CARGO_TARGET_DIR/reference-$revision"
    (cd "$tmp/rust" && CARGO_TARGET_DIR="$ref_target" "${build[@]}")
    reference="$ref_target/debug/today-crm-server"
fi
unset PGHOSTADDR PGSERVICE PGOPTIONS CRM67_OWNER_EMAIL CRM67_OWNER_PASSWORD_FILE CRM67_IMPORTED_TEST_URL
unset UPLOAD_DIR COOKIE_SECURE CRM67_IDLE_RULES
export PGHOST="$tmp" PGUSER=crm67_test PGPORT=5432 PGDATABASE=postgres
initdb -U "$PGUSER" -A trust -E UTF8 --no-locale -D "$tmp/db" >/dev/null
cat >>"$tmp/db/postgresql.conf" <<EOF
logging_collector = on
log_destination = 'jsonlog'
log_directory = '$tmp'
log_filename = 'plans.log'
EOF
pg_ctl -D "$tmp/db" -o "-h '' -k $tmp -p $PGPORT" -l "$tmp/server.log" -w start >/dev/null
cases=("$@")
if [[ ${1:-} == --all ]]; then
 cases=()
 while IFS= read -r file; do cases+=("$file"); done < <(node -p 'require("./tests/http-files.json").join("\n")')
 (( ${#cases[@]} > 0 )) || exit 2
elif (( ! $# )); then
 cases=(tests/{api-accounts,api-contacts,api-deal-setup,api-deals,api-files,api-scope,api-search,api-tasks,api-v4,api-v4-sort,api-v4-write,contact-phones,pipeline-archive,pipeline-favorites,record-files,required-rules,access-scope,access-roles,access-stage3-journal,access-expiry,access-own,access-catalog,access-guest-writes,access-policy,activity-page,comms-templates,contact-emails,custom-skin,donate-reminder,duplicates-similar-hidden,mcp-download,password,webhook-worker,search-words,search-typos,tag-colors,task-checklist,task-reschedule,theme-route,pipeline-groups,deal-fields-shown,report-prefs,result-hints,duplicates}.test.js)
fi
run() {
  echo "=== $2 (${#cases[@]} files) ==="
  TODAY_CRM_SERVER="$reference" CRM67_COMPARE_PG=$1 TODAY_CRM_TEST_SERVER="$2" node --test --test-timeout=90000 --test-concurrency=3 --test-reporter=tap --test-reporter-destination=stdout \
    --test-reporter=./tests/compare-reporter.mjs --test-reporter-destination="$tmp/$1.jsonl" "${cases[@]}"
}
status=0
run 0 "$reference" || status=1
run 1 "$tmp/postgres-server" || status=1
node scripts/check-crm67-comparison.mjs "$tmp/0.jsonl" "$tmp/1.jsonl" "${cases[@]}" || status=1
exit "$status"
