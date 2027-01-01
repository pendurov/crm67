#!/bin/sh
# CRM 67 — изменённая версия today CRM, 2027-01-01.
# Run by the PostgreSQL image only when initializing an empty data directory.
(
    set -eu
    case "${CRM67_PG_PASSWORD:?}" in
        *[!0-9a-fA-F]*) echo 'Expected hexadecimal CRM67_PG_PASSWORD' >&2; exit 1 ;;
    esac
    [ "${#CRM67_PG_PASSWORD}" -ge 32 ] || exit 1
    psql -X -v ON_ERROR_STOP=1 --username "${POSTGRES_USER:-postgres}" --dbname postgres <<'SQL'
\getenv app_password CRM67_PG_PASSWORD
CREATE ROLE crm67 LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE PASSWORD :'app_password';
CREATE DATABASE crm67 OWNER crm67;
SQL
)
