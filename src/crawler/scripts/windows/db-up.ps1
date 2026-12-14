# Start local crawler Postgres and ensure all crawler databases exist.
# Requires: cargo install sqlx-cli --no-default-features --features rustls,postgres

$composeDir = "$PSScriptRoot\..\.."
docker compose -f "$composeDir\docker-compose.yml" up -d
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$dbUrls = @(
  "postgres://postgres:postgres@localhost:5432/crawler_server",
  "postgres://postgres:postgres@localhost:5432/crawler_demo",
  "postgres://postgres:postgres@localhost:5432/crawler_demo_scraper",
  "postgres://postgres:postgres@localhost:5432/crawler_demo_spider"
)

foreach ($dbUrl in $dbUrls) {
  cargo sqlx database create --database-url $dbUrl
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

# Statement statistics are kept for the whole server and read from the `postgres` database
# (docs/crawler/operations.md#statement-statistics).
docker compose -f "$composeDir\docker-compose.yml" exec -T postgres psql -U postgres -d postgres -q -c "CREATE EXTENSION IF NOT EXISTS pg_stat_statements"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "Local crawler Postgres is up and databases are ready."
