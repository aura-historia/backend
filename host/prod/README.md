# Prod Compose project

[`compose.yaml`](compose.yaml) runs the prod runtime on the host as one Compose project,
`aura-prod`, from images built from this repository and Fluent Bit's:

| Service | Tier | Role |
| --- | --- | --- |
| `postgres` | serving | PostgreSQL 16 with data checksums and pgBackRest ([image](postgres/Dockerfile)) |
| `api-a`, `api-b` | serving | Two API replicas behind Caddy's health checks |
| `mcp` | serving | MCP server |
| `caddy` | serving | The only public listener, 443 ([image](caddy/Dockerfile), [config](caddy/Caddyfile)) |
| `worker` | pipeline | Outbox dispatcher and queue consumers |
| `crawler-logs` | pipeline | Ships the host crawler's journal to CloudWatch ([crawler logs](#crawler-logs)) |
| `ops`, `migrate`, `bootstrap`, `restore-check` | pipeline | One-shot commands, never started by `up` |

OpenSearch keeps its own project ([compose](../../opensearch/prod/compose.yaml)) and volumes;
the application containers join its `search` network, so it must be running first.
The crawler stack stays in its own project in the batch tier. Tiers, memory limits and the
firewall are in the [host guide](../README.md).

Every command goes through [`compose.sh`](compose.sh) as root, from the stable checkout:
`sudo host/prod/compose.sh ps`, `... logs -f worker`, `... run --rm ops inspect`.

## Networks

- `database` is internal: PostgreSQL and the application containers, no route out.
- `backup` is PostgreSQL's only route out, for pgBackRest's S3 traffic.
- `default` gives the application containers and Caddy their egress, and Caddy its upstreams.
- `crawler-logs` is the crawler log shipper's egress; it reaches no other service.
- `search` is the OpenSearch project's network. The application processes connect to
  `https://opensearch:9200` and trust the node's private CA (`OPENSEARCH_CA_CERT_FILE`).

Nothing but Caddy publishes a port.

## Secrets

`/etc/aura-historia/prod/` holds everything the project reads that is not in the repository.
It is root-owned and mode 0700; Compose reads its env files as root and passes each service
only the files it lists.

| File | Content |
| --- | --- |
| `compose.env` | Compose interpolation: application image, its revision, backup bucket |
| `settings.env` | Non-secret deployment settings: Cognito, Vertex AI (with the embedding batch bucket), Stripe IDs, email senders, the [content-notice decision copy](../../docs/content-notices.md#decision-email) mailbox |
| `secrets/<credential>.env` | One credential per file, mode 0600 |
| `opensearch-root-ca.pem` | The OpenSearch node's CA certificate (public), mode 0644 |
| `google-credentials.json` | The keyless [Vertex AI configuration](../../docs/infra.md#vertex-ai-credentials), mode 0644 |
| `backup-recipient.asc` | The operators' OpenPGP public key for the encrypted copy |

[`templates/`](templates) lists every file and key. `sudo host/prod/secrets.sh init` creates
the missing files from it, generating the PostgreSQL role passwords, the pgBackRest
passphrase and the newsletter confirmation token key so that each value agrees across the
files that share it; it never overwrites a file. Fill in the rest, then `sudo host/prod/secrets.sh check` must pass. Sources:

- `aws.env` and `pgbackrest.env`: the host IAM user's access key ([host access](../../docs/infra.md#host-access)); rotate both files together.
  Docker's log driver reads `aws.env` too, so after a rotation also restart Docker
  ([logs](#logs)) before deleting the old key.
- `caddy.env`: a Cloudflare API token limited to *Zone.Zone read* and *Zone.DNS edit* on
  the zone, and the [origin secret](../../docs/infra.md#cloudfront-origin-lock).
- `cognito-trigger.env`: the [trigger signing key](../../docs/infra.md#host-access).
- `newsletter-confirmation.env`: generated; the API and the worker share it. Replace it only
  after a leak ([double opt-in](../../docs/marketing-consent.md#grants-and-double-opt-in)).
- `opensearch-*.env` and `opensearch-root-ca.pem`: the OpenSearch stable checkout's
  `.private/` directory.
- The provider keys and `settings.env`: the providers' consoles.

Changing a file takes effect when the services that list it are recreated
(`compose.sh up -d <service>`).

**Encrypted copy.** `secrets.sh copy` (daily timer) encrypts the whole directory to
`backup-recipient.asc` and uploads it to `secrets/` in the backup bucket, which keeps earlier
versions. The private key never touches the host; without it and the pgBackRest passphrase
inside the copy, no backup can be restored. Restore the directory from the copy instead of
running `init` again on a host that had data.

## PostgreSQL

The database is `aura`. [`pg_hba.conf`](postgres/pg_hba.conf) lets the superuser in only as
the container's own `postgres` user (`compose.sh exec -u postgres postgres psql -d aura`);
every other role uses its password. On first initialization the image creates
`aura_admin`, a non-superuser with `CREATEROLE` that owns the database. `bootstrap` connects as it and creates the roles:

- `aura_runtime`: `api`, `mcp`, `worker` and the `ops` jobs; applications never connect as
  superuser.
- `aura_migrator`: the `migrate` service only, which reads the reviewed plan from stdin:
  `compose.sh run --rm -T migrate migrate --plan /dev/stdin < plan.json`.
- `aura_inspector`: read-only, for `ops inspect-schema`.
- `aura_crawler_ingestion`: the crawler, which may only call the ingestion enqueue function.

The settings and connection budget are in [`postgresql.conf`](postgres/postgresql.conf); keep
`max_connections` above the sum of the pools.

### Statement statistics

`pg_stat_statements` counts every top-level statement, with I/O and WAL timing. A database
initialized before it was preloaded needs `CREATE EXTENSION pg_stat_statements;` once, as the
superuser. The top statements by total time, with their reads and WAL:

```sql
SELECT round(total_exec_time) AS total_ms, calls, round(mean_exec_time::numeric, 1) AS mean_ms,
       shared_blks_read AS blocks_read, round(blk_read_time) AS read_ms,
       pg_size_pretty(wal_bytes) AS wal, left(query, 120) AS query
FROM pg_stat_statements ORDER BY total_exec_time DESC LIMIT 20;
```

Order by `wal_bytes` or `blk_read_time` for the largest writers or readers. Around a
measurement, run `SELECT pg_stat_statements_reset();` first and read the view after; the
statistics also restart with the database. Statements over a second are logged with their text,
without bind parameters, to the `postgres` log group.

### Crawler

The crawler runs on the host, outside Compose. PostgreSQL also listens on a socket in
`/run/aura-historia/postgresql`, which only the database container can write and only the
`crawler` group can enter. Peer authentication maps uid 999, the image's `postgres` user, to the
superuser on this socket too, so no host process with access to this directory may run as uid 999.
On this host uid 999 is the crawler database container's user, which does not mount it
([#3078](https://github.com/aura-historia/backend/issues/3078)). Set in
`/etc/crawler/crawler.env`, with the password from `postgres-bootstrap.env`:

```
PRODUCT_LISTING_INGESTION_DATABASE_URL=postgres://aura_crawler_ingestion:<password>@localhost/aura?host=/run/aura-historia/postgresql
```

## Caddy

CloudFront forwards the viewer `Host`, so Caddy serves `api.` and `mcp.` under their public
names and holds their certificates. Those names resolve to CloudFront, so certificates come
through the Cloudflare DNS challenge; port 80 stays closed. A request reaches an upstream only
with the current origin secret in `X-Origin-Verify` (or, while rotating, `ORIGIN_VERIFY_PREVIOUS`);
everything else, including any request while the secret is unset, gets 403. The header is
removed before the request is forwarded. The API is balanced over both replicas, and a replica
that fails `/v1/health` is taken out until it passes again.

Caddy writes one access line per request to `api.` and `mcp.` (logger `http.log.access`) with
only the method, host, path, status, `duration` in seconds and response `size`: the query
string is cut to `?`, and headers and addresses are dropped, because they hold credentials,
signatures, OAuth codes and the viewer's address. At about 230 bytes a line, a day of today's
traffic is well under 200 MB of the `caddy` group. The applications log only failures and slow
statements, so this is the one record of request latency. Logs Insights on `/aura-historia/prod/host/caddy`:

```
filter logger = "http.log.access"
| parse request.uri /^\/(?<version>v1\/)?(?<resource>[^\/?]*)/
| stats count(*) as requests, pct(duration, 50) as p50, pct(duration, 95) as p95,
  max(duration) as slowest by request.host, request.method, resource, status
| sort requests desc
```

Narrow it to one route with `filter request.uri like /\/similar/`, or to failures with
`filter status >= 400`. A metric filter on the same lines counts `status >= 500` for the
`…-host-origin-5xx` alarm; `filter status >= 500` in the query names the failing routes.

## Logs

Every service logs to its own CloudWatch Logs group, `/aura-historia/prod/host/<service>`, kept
30 days ([monitoring](../../docs/infra.md#monitoring)); `ops`, `migrate` and `bootstrap` share
`ops`, and `restore-check` uses `postgres`. Streams are named after the containers. Docker's
`awslogs` driver ships them, so no agent runs, and it keeps a local copy, so
`compose.sh logs <service>` still works. It is non-blocking: while CloudWatch is unreachable a
service never waits for its log output, and lines beyond the 4 MB buffer are lost.

The driver runs in the Docker daemon and signs with the daemon's own credentials:
`install.sh prod` installs a `docker.service` drop-in ([`awslogs.conf`](docker/awslogs.conf))
that loads `secrets/aws.env`, and sets Docker's `live-restore`, so restarting Docker keeps
every container running. After installing it, or after changing `aws.env`,
`sudo systemctl restart docker`; check that new events arrive in the groups before deleting an
old key.

### Crawler logs

The crawler runs outside Compose and logs JSON lines to the journal. The `crawler-logs` service
runs [Fluent Bit](crawler-logs/fluent-bit.yaml): it reads the journal of `crawler-server` and
`review-agent-runner` through a read-only mount and sends each line unchanged to
`/aura-historia/prod/host/crawler`, kept 7 days, one stream per unit. It ships what the crawler
logs at its own `LOG_LEVEL`; the crawler's metric records ignore that level and arrive with the
header that tells CloudWatch to turn them into `AuraHistoria/Crawler` metrics
([metrics and alarms](../../docs/crawler/operations.md#metrics-and-alarms)). Its own output goes
to the same group, in a stream named after its container. It signs with the host user's key
from `aws.env`, and the monitoring stack creates the group; the shipper never creates one.

Its journal cursor and the lines not yet delivered are in the `crawler-logs-state` volume, so a
restart resumes where it stopped. While CloudWatch is unreachable it keeps retrying, holding up
to 512 MB of lines on disk and dropping the oldest beyond that. Without a cursor, as on its first
start, it begins at the journal's end. A change to its configuration takes
`compose.sh up -d --force-recreate crawler-logs`.

## Monitoring

The worker publishes the host's health metrics once a minute
([contract](../../src/aura-historia-worker/README.md#health-metrics)); the `monitoring` and
`edge-monitoring` stacks hold the alarms that email the operators
([alarms](../../docs/infra.md#monitoring)). The worker reads host paths through two read-only
mounts. In `/var/lib/aura-historia/prod/backup`, `backup.sh` touches `last-success` after each
successful full or differential backup, and the free space reported is that of the host's root
filesystem, which holds Docker, PostgreSQL and OpenSearch. In `/var/lib/aura-historia/prod/jobs`,
each [scheduled job](#scheduled-jobs) touches its marker after a success.

When `slow-statements` fires, the API and MCP logged statements of at least 1 s as sqlx's
`slow statement: execution time exceeded alert threshold` warning. In the `api` and `mcp`
groups, each warning names the statement by `fields.summary` and in full by
`fields.db.statement`, its duration by `fields.elapsed_secs`, and the request by `span.method`
and `span.path`. Every MCP request has the path `/v1`, so there only the statement says which
tool ran it:

```
filter target = "sqlx::query" and fields.message like /^slow statement/
| stats count(*) as statements, max(fields.elapsed_secs) as slowest by fields.summary, span.path
| sort statements desc
```

A statement of about 5 s hit the service statement timeout, and one of about 1 s may have hit
the lock timeout; either failed its request. Caddy's [access log](#caddy), narrowed to the API
path, shows the status and duration each request got.

To test an alarm, cause its condition where that is harmless, or else set its state by hand,
which tests the notification path only, and confirm the email arrives, then the OK email:

| Alarm | Controlled test |
| --- | --- |
| heartbeat missing | `compose.sh stop worker` for six minutes, then `compose.sh up -d worker`; jobs wait meanwhile |
| backup stale | Clears with `backup.sh diff`; before the first backup it is in alarm already |
| parked jobs | Fires when custody grows and clears 5 minutes later; `ops inspect` shows what is kept |
| scheduled job stale | `systemctl start aura-prod-ops@<job>` touches its marker and clears it; before the worker mounts the markers every job alarm fires |
| disk faults | Fires an hour after `systemctl stop aura-prod-disk-health.timer` (missing data breaches); clears within an hour of `systemctl start` |
| OOM kills | Fires 15 minutes after `systemctl stop aura-prod-resource-health.timer` (missing data breaches); clears after `systemctl start` |
| container restarts | `docker run -d --name restart-test --restart always busybox false` for a few minutes, then `docker rm -f restart-test` |
| crawler scraper pass stalled, no captures | Fire while the crawler is stopped, and clear once its passes record again; a stopped `crawler-logs` fires them too |
| PostgreSQL unreachable, backlog age, ingestion rejected, slow statements, low free disk, disk wear, serving I/O pressure, search latency, crawler spider runs failing, CloudFront 5xx | `aws cloudwatch set-alarm-state --alarm-name <name> --state-value ALARM --state-reason test` (the 5xx alarms in `us-east-1`); the next evaluation resets it |

## First start

On the host, from the stable checkout of a reviewed ref, with the OpenSearch project running
and the `monitoring` stack deployed:

1. `sudo host/install.sh prod`: socket and state directories, external volumes, units, Docker's
   log credentials.
2. `sudo host/prod/secrets.sh init`, fill in the files, `sudo host/prod/secrets.sh check`, then
   `sudo systemctl restart docker` so the log driver has the key.
3. `sudo host/prod/compose.sh build postgres caddy`.
4. `sudo host/prod/compose.sh up -d --wait postgres`, then `sudo host/prod/backup.sh stanza`:
   WAL archiving fails until the stanza exists.
5. `sudo host/prod/compose.sh run --rm bootstrap`: creates the roles and applies every
   migration.
6. `sudo host/prod/compose.sh up -d`, then `sudo host/prod/backup.sh full`.
7. `sudo host/prod/backup.sh restore-check` once.
8. Install the operators' OpenPGP public key as `backup-recipient.asc`, then
   `sudo host/install.sh prod-timers`.
9. Set up [deploy access](#deploy-access); from then on every release is a deploy.

## Deploys

Every deploy is a backend release: an immutable GitHub release whose tag,
`backend-YYYYMMDD-HHMM` in UTC, names a commit on `develop`. Publishing the release starts the
[Deploy workflow](../../.github/workflows/deploy.yml). The workflow refuses any other ref and
any tag without a published, immutable full release. Other releases, such as the crawler's, do
not start it:

1. It builds the commit's image with the same image and Compose smoke tests as a pull request.
   A separate job, the only one allowed to write the package, publishes it as
   `ghcr.io/aura-historia/aura-historia:<commit>`. A commit already published reuses its image.
   The package is public, so the host pulls without a credential.
2. It builds the Cognito trigger zips, which it publishes for the
   [identity stack](../../docs/infra.md#deploying-the-cdk-stacks) once approved.
3. A reviewer of the `prod` environment approves the deploy.
4. It connects as the `deploy` user, whose only command is the installed deploy script,
   [`deploy.sh`](deploy.sh). The script runs the deploy as the transient unit
   `aura-prod-deploy.service` and streams its log; the unit finishes even if the connection
   drops, and a second deploy is refused while it runs. The deploy:
   - refuses a commit that is not on a deploy branch and an image built from another commit,
     before the checkout changes;
   - checks the commit out in the stable checkout and refuses it when the host configuration
     lacks a file or key its [templates](templates) require (`secrets.sh check`);
   - plans the migrations the database lacks from its ledger and the commit's migrations
     ([`migration_plan.py`](migration_plan.py)) and applies them as the migrator, which checks
     the plan against the migrations in the image. If anything up to here fails, no service
     restarts and the checkout goes back; migrations already committed stay applied;
   - writes the image and commit to `compose.env`, so later restarts, timers and reboots use
     them;
   - restarts `api-a`, then `api-b`, each once the other answers `/v1/ready` and Caddy routes
     to it again, so the API keeps serving; then the worker, which finishes its in-flight jobs
     first; then `mcp`, which is briefly unavailable;
   - checks that all four run the deployed image, records the deployment in
     `/var/lib/aura-historia/prod/deploys.log` and removes unused application images built
     more than 30 days ago.

Release with [`release.sh [<commit>]`](release.sh) from a clone, by default the tip of
`develop`. It names the release after the current minute and asks GitHub for release notes
since the previous backend release. Without that starting tag GitHub would start them at the
newest release of any kind. The notes list the pull requests merged in between, not commits
pushed directly. One deploy runs at a time.
`sudo /usr/local/sbin/aura-prod-deploy status` shows the deployed commit, the last deployments
and the last deploy's log.

**Rollback** redeploys an earlier release:
`gh workflow run deploy.yml --ref backend-YYYYMMDD-HHMM`. A redeploy runs that release's own
workflow definition, because the definition comes from the tagged commit. Migrations are
meant to only expand the schema, so the earlier code runs on the newer schema and the deploy
applies no migration; check [release compatibility](../../docs/infra.md#release-compatibility)
for exceptions before rolling back. The deploy refuses a commit whose migrations the database
lacks while it also has migrations that commit does not know. A migration that runs outside a transaction never deploys; the migrator refuses it,
and it needs a reviewed manual procedure.

**Changes a deploy does not apply.** It restarts only `api-a`, `api-b`, the worker and `mcp`.
Its output ends with the changed files that need an operator: `postgres/` and `caddy/` take
`compose.sh build <service>` and `compose.sh up -d --force-recreate <service>` (a changed
bind-mounted file alone does not recreate the container), and `crawler-logs/` the same without
the build; the units, tmpfiles and `docker/`
`install.sh prod`; the deploy script, the planner and [`host/deploy/`](../deploy)
`install.sh deploy`, after the deploy that brings them; `host/systemd`, `host/firewall` and
`host/ssh` the matching `install.sh` command; `opensearch/prod` the
[OpenSearch runbook](../../docs/opensearch-stage.md). A change to `compose.yaml` that touches
`postgres`, `caddy` or `crawler-logs`, or adds a service, takes `compose.sh up -d <service>`; a new template key or file takes
`secrets.sh init` and its value before the deploy.

### Deploy access

- The `deploy` user has no password and logs in only with the key in
  `/etc/aura-historia/deploy/authorized_keys`. sshd forces its command and allows no TTY or
  forwarding ([`sshd.conf`](../deploy/sshd.conf)); sudo lets it run the installed deploy
  script as root and nothing else ([`sudoers`](../deploy/sudoers)). The script takes only
  `deploy <commit> <image>` or `status` and validates both.
- `sudo host/install.sh deploy < deploy.pub` installs the user, the script and the key's
  public half. Rerun it, from the stable checkout, after a deploy that changes those files and
  to rotate the key.
- The `prod` GitHub environment requires a reviewer and admits only `backend-*` tags. A tag
  ruleset lets only repository admins create, move or delete `backend-*` tags, so no other
  writer can start a deploy. The repository's release immutability locks a published release's
  tag. The environment holds the secrets `PROD_DEPLOY_SSH_KEY` (the private key) and `PROD_DEPLOY_HOST` (the
  host's address) and the variable `PROD_DEPLOY_KNOWN_HOSTS`: the host's ed25519 key as
  `aura-prod ssh-ed25519 …`, under an alias so the address is never logged.
- GitHub's runners have no fixed addresses, so port 22 stays open; SSH must accept keys only
  (`install.sh ssh`).

## Scheduled jobs

systemd timers ([units](systemd)) run these schedules, in UTC; `install.sh prod` installs
them with the checkout's path and `install.sh prod-timers` enables them. A job never starts the stack (`run --no-deps`), and a run still
going when the next is due is not started twice.

| Timer | Runs |
| --- | --- |
| `aura-prod-backend-cleanup` | `ops backend-cleanup`, hourly |
| `aura-prod-fx-refresh` | `ops fx-refresh`, 06:00 and 18:00 |
| `aura-prod-periodic-match` | `ops periodic-match`, 15:00 |
| `aura-prod-marketing-lifecycle-sync` | `ops marketing-lifecycle-sync`, every 15 minutes from :07 ([lifecycle properties](../../docs/marketing-consent.md#lifecycle-properties)) |
| `aura-prod-backup-full` | full backup, Sundays 02:30 |
| `aura-prod-backup-diff` | differential backup, Monday to Saturday 02:30 |
| `aura-prod-secrets-copy` | encrypted copy of `/etc/aura-historia/prod`, 04:00 |
| `aura-prod-disk-health` | RAID and NVMe health metrics ([disks](../README.md#disks)), every 15 minutes from :03 |
| `aura-prod-resource-health` | OOM kills, container restarts and serving-tier pressure ([resource health](../README.md#resource-health)), every 5 minutes from :01 |

`systemctl list-timers 'aura-prod-*'` shows the next and last runs; failed runs show in
`systemctl --failed 'aura-prod-*'` and `journalctl -u 'aura-prod-*'`. After each success an
`ops` job touches `/var/lib/aura-historia/prod/jobs/<job>`; the worker publishes the markers'
ages and each job alarms once it misses a run ([alarms](../../docs/infra.md#monitoring)).
`install.sh prod-timers` creates a missing marker, so a newly scheduled job has its full
interval to succeed.

## Backups

pgBackRest ([config](postgres/pgbackrest.conf)) archives WAL continuously and keeps its
repository under `pgbackrest/` in the backup bucket, encrypted with the passphrase in
`pgbackrest.env` before upload. Weekly full and daily differential backups keep every point of
the last 7 days restorable; pgBackRest expires older backups and WAL itself. If S3 is
unreachable, WAL queues up to 16 GiB and is then dropped rather than filling the disk, which
breaks point-in-time recovery until the next backup. `sudo host/prod/backup.sh info` shows
the backups and the WAL range. Each successful full or differential backup touches the marker
the [backup alarm](#monitoring) watches. OpenSearch is not backed up; `ops reproject-all` rebuilds it
from PostgreSQL ([rebuild](../../docs/durable-worker-runbook.md#projection-fences-and-rebuild)). The
worker drained about 110 listings per second in the 2026-11-19 cutover rehearsal, so rebuilding
4 million listings takes about 10 hours, during which search is incomplete.

### Restore

`sudo host/prod/backup.sh restore-check` restores the newest backup and the archived WAL after
it into a throwaway container, never into the running database: it replays to the end of
the archive without archiving, prints the migration and table counts, stops the copy and
verifies its data checksums. To restore the database itself, stop the stack, move the data
volume aside, and run pgBackRest's `restore` into an empty `postgres-data` volume with the
same image (`compose.sh run --rm --no-deps -u postgres --entrypoint pgbackrest postgres --stanza=aura restore`
as user `postgres`), optionally with `--type=time --target=<timestamp>`.
