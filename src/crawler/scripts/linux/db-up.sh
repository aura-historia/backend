#!/usr/bin/env bash
set -euo pipefail

source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/db-common.sh"

docker compose -f "${COMPOSE_FILE}" up -d

for db_url in "${DB_URLS[@]}"; do
  cargo sqlx database create --database-url "${db_url}"
done

# Statement statistics are kept for the whole server and read from the `postgres` database
# (docs/crawler/operations.md#statement-statistics).
docker compose -f "${COMPOSE_FILE}" exec -T postgres \
  psql -U postgres -d postgres -q -c "CREATE EXTENSION IF NOT EXISTS pg_stat_statements"

echo "Local crawler Postgres is up and databases are ready."
