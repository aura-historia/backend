# Infrastructure and operations

This runbook owns how production is operated: the host's runtime, its credentials, scheduled
work and recovery, and the resources that stay on AWS. The [host guide](../host/README.md) and
the [prod Compose project](../host/prod/README.md) own the host's procedures;
[local CDK tooling](../infra/README.md) owns build, test and synth commands;
[architecture](arch.md) owns design guardrails. Checked-in configuration and a successful synth
are **not evidence of deployed state or workload readiness**: verify the running host and the
physical AWS resources at each change.

## Releases

Application releases build in GitHub Actions and deploy to the host; the
[host deploy runbook](../host/prod/README.md#deploys) owns that path, its approval and its
rollback. The CDK app is never part of a release: an operator deploys its stacks with
`cdk deploy` as described in [deploying the CDK stacks](#deploying-the-cdk-stacks).

## Host

One host runs the whole application next to OpenSearch and the crawler:

| Concern | Owner |
| --- | --- |
| cgroup tiers, memory plan, firewall, SSH and the deploy user | [Host guide](../host/README.md) |
| The `aura-prod` Compose project: API replicas, MCP, worker, PostgreSQL, Caddy and its networks | [Prod Compose project](../host/prod/README.md) |
| Secret files and their encrypted copy | [Secrets](../host/prod/README.md#secrets) and [runtime credentials](#runtime-credentials) |
| Deploys and rollback | [Deploys](../host/prod/README.md#deploys) |
| Timers for scheduled work and backups | [Scheduled jobs](../host/prod/README.md#scheduled-jobs) and [scheduled work](#scheduled-work) |
| pgBackRest backups and restore | [Backups](../host/prod/README.md#backups) |
| OpenSearch | [OpenSearch operations](opensearch-stage.md) and [rebuilding OpenSearch](#rebuilding-opensearch) |
| Outbox, job queue, custody and redrive | [Worker runbook](durable-worker-runbook.md) |
| Container logs, health metrics and alarms | [Monitoring](#monitoring), [logs](../host/prod/README.md#logs) and [alarm tests](../host/prod/README.md#monitoring) |

The API, MCP and the Cognito triggers' internal endpoints answer only requests that carry
CloudFront's origin secret ([origin lock](#cloudfront-origin-lock)); PostgreSQL and OpenSearch
never leave the host's networks.

## Runtime credentials

Every runtime credential is a root-owned file on the host, one credential per file; the
[secrets section](../host/prod/README.md#secrets) lists them and their sources. Compose passes a
service only the files it lists, and a process reads its settings and credentials once at
startup ([process startup](../src/platform-process/README.md)), so a changed credential takes
effect when the services that list it are recreated (`compose.sh up -d <service>`). Runtime
code never fetches a secret per request or job. `settings.env` holds non-secret settings only.
Never put credentials in the repository, CLI arguments, logs or deploy output.

To change a third-party credential, install the new value, recreate the services that list it,
verify it in use and only then revoke the old one; keys overlap, so this is interruption-free.
A PostgreSQL role password is shared by every file that carries it: change it in PostgreSQL and
in each of those files together, then recreate the services that list them. Until they are
recreated, their new connections fail with SQLSTATE `28P01`.

### AWS credentials

Every AWS call of the host (SES, Amazon Location, the Cognito admin calls, the consent-evidence
groups, metrics and pgBackRest's S3 traffic) uses the host IAM user's access key
([host access](#host-access)) through the SDK's default credential chain. The processes need
`AWS_REGION=eu-central-1`, `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` in their environment,
from a root-only env file. Pass the key itself, not a `_FILE` variable or a shared credentials
file: the Google client below reads only the environment.

### Edge credentials

The resources that stay on AWS take their credentials at deployment, never at runtime:
CloudFront's origin secret, the identity providers' client secrets and the Cognito triggers'
signing key are Secrets Manager secrets that CloudFormation resolves into those resources'
configuration when it updates them. Each is pinned by a `<Name>CredentialVersion` stack
parameter that the template's `AuraHistoria::CredentialVersions` metadata maps to its secret;
[`credentials.ts`](../infra/src/credentials.ts) owns the names and JSON fields. Templates accept
only the UUID version IDs Secrets Manager generates; never supply a client request token. When
deploying a stack, pass each of its `<Name>CredentialVersion` parameters the secret's
`AWSCURRENT` version ID (`aws secretsmanager describe-secret --secret-id <name> --query VersionIdsToStages`).
The deployed configuration holds plaintext: restrict read access to it. The SSM `String`
parameters the app reads hold non-secret configuration only, because change sets report their
resolved values.

### Vertex AI credentials

Vertex AI stays keyless. `GOOGLE_APPLICATION_CREDENTIALS` names a Workload Identity Federation
configuration of type `external_account` with an AWS credential source: the Google client signs an
STS `GetCallerIdentity` request with the host user's keys and exchanges it for a Google token.
On the Google side, in the project that runs Vertex AI:

- The workload identity pool's AWS provider trusts the workload account and maps
  `google.subject=assertion.arn`. If it has an attribute condition, the condition must admit
  `arn:aws:iam::<account>:user/aura-historia-prod-host`.
- The host user's principal,
  `principal://iam.googleapis.com/projects/<project-number>/locations/global/workloadIdentityPools/<pool>/subject/arn:aws:iam::<account>:user/aura-historia-prod-host`,
  holds the Vertex AI role the application needs, directly or through
  `roles/iam.workloadIdentityUser` on a service account that holds it.
- Product embedding batches stage in a Cloud Storage bucket of the same project, named in
  `VERTEX_AI_EMBEDDING_BATCH_BUCKET` and located in `VERTEX_AI_LOCATION`'s multi-region (`EU`
  for `eu`). It has uniform bucket-level access and a lifecycle rule that deletes objects 7 days
  after creation. The host's principal and the Vertex AI Service Agent
  (`service-<project-number>@gcp-sa-aiplatform.iam.gserviceaccount.com`), which reads a job's
  input and writes its output, each hold `roles/storage.objectUser` on the bucket
  ([recovery](durable-worker-runbook.md#product-embedding-recovery)).

On the host, generate the configuration with
`gcloud iam workload-identity-pools create-cred-config <provider resource> --aws` (plus
`--service-account` when impersonating) and delete `region_url` and `url` from its
`credential_source`: without them the client reads the region and keys from the environment
instead of an EC2 metadata server. Install it read-only and root-owned, and mount it into every
container that calls Vertex AI.

Fallback, only if federation is unavailable: point `GOOGLE_APPLICATION_CREDENTIALS` at a
service-account key file installed the same way, and rotate it by creating the new key before
deleting the old one.

## Remaining AWS resources

The application runs on the self-hosted host. The CDK app declares only what stays on AWS,
for `prod` in `eu-central-1`, except the CloudFront alarms; there is no AWS staging copy.
[`application-stack.ts`](../infra/src/application-stack.ts) composes five stacks:

| Stack suffix under `application-prod` | Ownership |
| --- | --- |
| `host` | The host's IAM user, the versioned backup bucket, the CloudFront origin secret, the Cognito triggers' signing key and the role that publishes their code |
| `identity` | Cognito pool, client, domains, identity providers and both Cognito triggers; the SES configuration set and its [suppression](#email-deliverability); the host user's Cognito admin grant |
| `api` | CloudFront distributions and Web ACLs for `api.` and `mcp.`, both on the host origin |
| `monitoring` | The host's container log groups, its health alarms and their email topic |
| `edge-monitoring` | In `us-east-1`: the CloudFront 5xx alarms and their own email topic |

The `assets.` distribution and its bucket, the SES identity, DNS and the host itself are
externally owned; CDK does not reconcile them. The two consent-evidence log groups
(`/aws/lambda/aura-historia-api-prod` and `/aws/lambda/cognito-post-confirmation-prod`) never
expire and are retained when the stack that created them is deleted. The app only references
them by name, in the host user's policy; never delete them.

### Email deliverability

Cognito's codes and every email of the host go through the configuration set
`aura-historia-prod-email`, so its sends carry the SES account's sender reputation. A hard bounce
counts against the account's bounce rate, and a high rate puts sending under review. The set
therefore states its suppression in CDK instead of inheriting the account's settings:

- Addresses that hard-bounced or complained join the account's suppression list, and SES drops
  later sends to them.
- [Auto Validation](https://docs.aws.amazon.com/ses/latest/dg/email-validation-auto.html) rates
  every recipient before every send of the set and drops the send when it rates the address
  `LOW`, unlikely to be deliverable, such as a domain that receives no mail or a mailbox it
  predicts does not exist. The threshold is a fixed `MEDIUM`, the only one whose effect AWS
  documents in a way that suits us: it drops only `LOW` and still sends to a `MEDIUM` address
  such as a dealer's role address `info@…`, which `HIGH` would drop; what the SES-managed
  threshold drops is not documented. It costs $0.01 per 1,000 validations, one per recipient,
  and a dropped send still counts as a send for billing and the daily quota.

A dropped send is reported as a `Permanent` bounce with subtype `EmailValidationSuppressed`. It
appears in the `AWS/SES` `Bounce` metric under the dimension `stage` `prod` and in the set's
bounce events, but not in `Reputation.BounceRate`. As a permanent bounce, with `BOUNCE` among the
reasons, it puts the address on the account's suppression list, which AWS also describes for Auto
Validation; the list is account-wide and keeps an entry until someone removes it. No alarm watches
the drops, so check the SES console's Email Validation dashboard and the `Bounce` metric after a
deploy and when users report missing mail, as AWS advises for a fixed threshold.

When a user reports missing mail, in `eu-central-1`:

1. `aws sesv2 get-suppressed-destination --region eu-central-1 --email-address …` shows whether
   and why the address is suppressed. Never remove a `COMPLAINT` entry.
2. `aws sesv2 get-email-address-insights --region eu-central-1 --email-address …` shows how the
   Email Validation API rates the address, for one paid validation; AWS does not document that
   Auto Validation uses the same verdict. If it is `LOW`, the user needs another address:
   removing the entry would only let the next send be dropped again.
3. Only for a `BOUNCE` entry whose address now rates `MEDIUM` or `HIGH`,
   `aws sesv2 delete-suppressed-destination --region eu-central-1 --email-address …` lets mail
   through again.

Sign-up itself does not call the paid
[Email Validation API](https://docs.aws.amazon.com/ses/latest/dg/email-validation-api.html):
it costs $0.01 per call, which anyone who scripts sign-ups could spend while sign-up has no bot
protection.

The set's suppression options replace the account's, and without reasons the set would suppress
nothing. To end Auto Validation, remove `autoValidationThreshold`, set `disableAutoValidation:
true` and keep `suppressionReasons`. After every deploy or rollback of `identity`, check the set
as [release compatibility](#email-suppression-options) describes.

### Host access

The `host` stack deploys independently of the others and before the host serves traffic.

- **Backup bucket.** pgBackRest's repository lives under `pgbackrest/` and the encrypted copy of
  the host's secret files under `secrets/`. The bucket is versioned, TLS-only and private, and is
  retained on deletion. pgBackRest expires its own backups; a replaced or deleted object stays
  recoverable as a noncurrent version for the configured number of days, just longer than
  pgBackRest's retention: the window to notice that a compromised host deleted the backups, and
  the bucket's main size factor after the WAL rate. The host user may read,
  write and delete current objects under those prefixes; the bucket policy denies it removing
  object versions or changing versioning, lifecycle or the policy itself.
- **Host IAM user.** One user with least privilege: SES `SendEmail` through the managed
  configuration set, the Amazon Location calls of the REST API and the geographic worker, the
  Cognito admin calls of the REST API and the identity deletion worker (granted by `identity` on
  the exact pool), `CreateLogStream`/`PutLogEvents` on the consent-evidence groups and the
  container groups under `/aura-historia/prod/host/`, and `PutMetricData` in the
  `AuraHistoria/Host` namespace. CloudFormation never creates its access key: an operator creates
  it, installs it in the host's root-only secret files and rotates it by creating the new key
  before deleting the old one.
- **Origin secret.** `/aura-historia/prod/edge/origin-verify` is generated once and retained.
  An operator installs its `value` in the host proxy's secret file. To rotate, put a new value,
  let the proxy accept both, deploy `api` with the new version in `OriginVerifyCredentialVersion`,
  then drop the old value from the proxy.
- **Trigger artifact publisher.** The Deploy workflow's approved `prod` job assumes this role
  through the account's GitHub OIDC provider and publishes both triggers' zips as
  `<binary>-prod-<commit>.zip` in `aura-historia-binary-artifacts-eu-central-1`, a versioned
  bucket outside the app. The role may only create such objects with `If-None-Match: *`, so it
  can never replace or delete them; set its ARN (`TriggerArtifactPublisherRoleArn`) as the `prod`
  environment's `PROD_TRIGGER_PUBLISHER_ROLE_ARN` secret, a secret because the ARN names the
  account and Actions logs are public.
- **Cognito trigger signing key.** `/aura-historia/prod/edge/post-confirmation-signing` is
  generated once and retained; its name predates the pre-sign-up trigger. Both triggers sign
  their requests to the host with it, each under its own purpose label, so a request signed for
  one internal endpoint never verifies at the other. A second key would add no isolation: both
  triggers' configurations hold the key in plaintext and are readable by the same principals. An
  operator installs its `value` as the API's `COGNITO_TRIGGER_SIGNING_KEY`, which verifies both
  endpoints; `identity` resolves it into both triggers at deployment through
  `PostConfirmationSigningCredentialVersion`. To rotate, put a new value, set the old one as the
  API's `COGNITO_TRIGGER_PREVIOUS_SIGNING_KEY` and the new one as its current key, deploy
  `identity` with the new version, which updates both triggers, then remove the previous key.

### CloudFront origin lock

Both distributions use one HTTPS-only custom origin: a dedicated, unproxied DNS name for the
host, read from the SSM `String` parameter `/origin/prod/host-domain-name`. Do not publish that
name. CloudFront forwards the viewer `Host` (AllViewer), so the host's proxy serves and routes
by the public hostnames and holds their certificates; the origin name only locates the host.
CloudFront adds the `X-Origin-Verify` header to every origin request, overwriting any viewer
value. The host's proxy accepts a request only with that header. Port 443 accepts every source,
so the header is the origin's only barrier and is a credential: whoever holds it reaches the
origin directly, past the Web ACLs, though still subject to the application's authentication and
rate limits. Rotate it as above when it may have leaked. Cache policies, response headers, selective caching and Web ACLs are
unchanged by the origin; see the [HTTP front door](http-api-front-door.md).

CloudFormation reads the origin name and the secret only when it updates a distribution. After
changing either, deploy `api` with a template change, such as the new secret version.

The Cognito triggers run outside any VPC, so neither can reach the host's database. Each calls
its internal endpoint on the host through the public API hostname, because only CloudFront adds
the origin secret the host requires, and signs the request with HMAC-SHA256 over its purpose,
timestamp and body. The host accepts a request only within five minutes of its own clock and only
for the configured user pool, and any failure, refusal or timeout fails the sign-up or
confirmation. The endpoints are not part of the public OpenAPI contract.

- **Post-confirmation** forwards each confirmation event to
  `/internal/cognito/post-confirmation`, which registers the user. Cognito also runs it for a
  password reset, so an identity the backend already registered replays it. A replay keeps the
  account's email whatever address the event carries.
- **Pre-sign-up** refuses every sign-up, native, admin-created or federated, whose email is
  invalid or has non-ASCII characters before the `@`: SES, which sends Cognito's codes and the
  backend's transactional emails, cannot address such a local part. The account keeps an
  international domain in punycode, the form SES sends to and newsletter consent holds:
  registration stores that form, and the account lookup and the link check compare it. Cognito
  keeps the address as submitted, the trigger cannot change it, Cognito sends a native
  account's codes there and copies a linked provider's email onto the account. So a native or
  admin-created sign-up, and a federated one that would link, must submit the domain in that
  form already (as the WHATWG URL host parser converts it) and is refused otherwise; a new
  federated account is converted. No account may hold an email outside that form: a converting
  client could not sign it in, and a first federated sign-in would create a separate account
  for its mailbox. It refuses every kind of sign-up whose email is not bare (display text,
  spaces or angle brackets), which the provider cannot address either; the trigger checks this
  itself, because an older account may hold such an address. It refuses every kind of sign-up
  at a [disposable email domain](#disposable-email-domains) too. The trigger runs only when an
  account or a federated identity is created, and returns early for native and admin-created
  sign-ups. For a federated sign-up it applies the provider policy, then asks
  `/internal/cognito/pre-sign-up` whether the email already has an account; the
  host answers only the decision (allow, reject, or link to the persisted Cognito identity
  and canonical email). The trigger performs the link itself with its own Cognito grant,
  so the host user needs none. The lookup must answer within 2.5 seconds so that the link call
  still fits Cognito's five-second limit. The answer reveals whether an email has an account, so
  only signed requests get one, and neither side logs the email or the decision.

Cognito's copy of an email can change after sign-up without either trigger: a provider's
attribute mapping writes it at every federated sign-in, also onto an account a provider identity
was linked to, and `UpdateUserAttributes` writes it with the user's access token. The account
keeps its own email, which the backend's emails, Loops and newsletter consent use, while Cognito
signs the user in and sends its codes with its copy. The public client keeps write access to
`email`, because Cognito writes a provider's mapped attributes through it and fails the
federated sign-in otherwise, and `email` stays mapped, because it is required. Linking compares
Cognito's copy with the account's email, so once they differ a federated sign-up for either
address cannot link: the account's address is refused, and Cognito's creates another account.
Because a signed-in user can verify a new address in Cognito, a stolen access token can redirect
password recovery to the holder's mailbox and so take over the account; registration does not
prevent it. This is an accepted risk: it needs a stolen session, which can already lock the owner
out, and closing it would mean refusing Cognito's email-change verification or the token's
attribute scope.

Their code is the zips the [Deploy workflow](../host/prod/README.md#deploys) published for the
commit `identity` names in `CognitoTriggersRevision`; each new commit publishes a function version,
whose description is that commit, and Cognito invokes each function's `live` alias.

### Production deletion protection

CDK enforces termination protection on every stack. The user pool has native deletion
protection, and the pool, SES configuration set, backup bucket and origin secret retain their
physical resources on deletion and replacement. **Never replace the user pool**: it holds every
account, and password hashes cannot be exported. Stack termination protection does not prevent
destructive updates or direct service API calls.

The `identity` stack requires the checked-in
[platform stack policy](../infra/stack-policies/protected-platform.json), which allows
modification but denies resource replacement and removal during updates. Apply it under
approved platform maintenance, from the repository root:

```sh
aws cloudformation set-stack-policy --region eu-central-1 \
  --stack-name application-prod-identity \
  --stack-policy-body file://infra/stack-policies/protected-platform.json
```

An update that intentionally replaces or removes an `identity` resource other than the pool
(such as a trigger permission) needs a reviewed, resource-specific
`--stack-policy-during-update-body`; never one that covers the pool.

### Monitoring

The alarms watch the host from AWS, so they fire when the host itself is gone. The worker
publishes the host's [health metrics](../src/aura-historia-worker/README.md#health-metrics) to
`AuraHistoria/Host` once a minute, a root timer adds the [disk health](../host/README.md#disks)
every 15 minutes, and metric filters count rejected ingestion commands in the worker's log and
slow statements in the API's and MCP's; Docker ships each service's
[logs](../host/prod/README.md#logs) to `/aura-historia/prod/host/<service>`, kept 30 days at the
`warn` level. The crawler's metric
records become `AuraHistoria/Crawler` metrics when its journal reaches
`/aura-historia/prod/host/crawler` ([crawler logs](../host/prod/README.md#crawler-logs)). Thresholds are in
[`config.ts`](../infra/src/config.ts):

| Alarm | Fires when |
| --- | --- |
| `…-host-heartbeat-missing` | No heartbeat for 5 minutes; missing data breaches, so a dead host, Docker or worker, or a host cut off from AWS, fires it |
| `…-host-postgres-unreachable` | PostgreSQL did not answer the worker for 3 minutes |
| `…-host-normal-backlog-age`, `…-host-bulk-backlog-age` | The oldest waiting job of the class is at least 15 minutes, or 12 hours for bulk, old |
| `…-host-parked-jobs` | More jobs or outbox snapshots entered failure custody in the last 5 minutes; it clears 5 minutes later, while custody is kept until an operator acts (see the [worker runbook](durable-worker-runbook.md)) |
| `…-host-ingestion-rejected` | ProductListing ingestion rejected a command in the last 5 minutes. A rejection is acknowledged without effect, so neither custody nor the backlog shows it; the worker log names its command and error code |
| `…-host-low-free-disk` | The host filesystem has at most 20% free, above OpenSearch's low watermark |
| `…-host-embedding-backlog-age` | Product embedding work that is neither committed nor parked is at least 36 hours old ([recovery](durable-worker-runbook.md#product-embedding-recovery)) |
| `…-host-backend-cleanup-stale`, `…-host-fx-refresh-stale`, `…-host-periodic-match-stale`, `…-host-marketing-lifecycle-sync-stale` | The [scheduled job](../host/prod/README.md#scheduled-jobs) has not succeeded for 2.5 hours (cleanup), 13 hours (FX refresh), 27 hours (matching) or 2 hours (Loops lifecycle sync): a missed FX refresh or matching run, two missed cleanups, or eight failed lifecycle syncs; a missing figure counts as stale |
| `…-host-disk-faults` | In the last hour a RAID member was missing, an NVMe drive reported a critical warning, or the [disk-health check](../host/README.md#disks) could not read a drive; an hour without a figure breaches |
| `…-host-disk-wear` | An NVMe drive has used at least 80% of its rated endurance |
| `…-host-oom-kills` | In the last 15 minutes the OOM killer ended a process in the serving or pipeline tier, or the [resource-health check](../host/README.md#resource-health) published nothing |
| `…-host-container-restarts` | Containers restarted at least 3 times in 15 minutes by their restart policy; deploys recreate containers and count no restart |
| `…-host-serving-io-pressure` | Serving-tier tasks waited for I/O at least 25% of the time in three consecutive 5-minute periods |
| `…-host-search-latency` | Product search and similar-listing requests took at least 2 s on average at the origin in three consecutive 5-minute periods, as Caddy's [access log](../host/prod/README.md#caddy) records them |
| `…-host-backup-stale` | The last successful backup is at least 26 hours old; no recorded backup counts as stale |
| `…-crawler-scraper-pass-stalled`, `…-crawler-no-captures`, `…-crawler-spider-runs-failing` | No scraper pass finishes for 90 minutes, the crawler captures nothing for a day, or fails unusually many spider runs ([crawler alarms](crawler/operations.md#metrics-and-alarms)); the first two fire while the crawler is stopped |
| `…-host-origin-5xx` | At least 10 requests to `api.` or `mcp.` failed with 5xx at the origin in two consecutive 5-minute periods, counted from Caddy's [access log](../host/prod/README.md#caddy); one failing endpoint fires it, which the CloudFront rate alarms miss |
| `…-host-slow-statements` | At least 3 API or MCP statements took at least sqlx's 1 s slow threshold in one 15-minute period; a quiet route failing on the 5 s statement timeout fires it below `…-host-origin-5xx` ([where to look](../host/prod/README.md#monitoring)). The worker's batch work is slow by design and not counted |
| `…-api-cloudfront-5xx-rate`, `…-mcp-cloudfront-5xx-rate` | At least 5% of a distribution's requests failed with 5xx in two consecutive 5-minute periods of at least 10 requests |

Every alarm emails its topic when it fires and when it clears. Each stack's topic subscribes the
address in the operator-owned SSM `String` parameter `/monitoring/prod/alarm-email` of its own
region, so the parameter exists in both `eu-central-1` and `us-east-1`; do not publish the
address. A subscription delivers nothing until the address confirms it, and CloudFormation
reads the parameter only when the subscription changes. CloudFront publishes its metrics only
in `us-east-1`, where CloudFormation cannot reference the `api` stack's distributions, so their
IDs are pinned in the configuration; replacing a distribution must update them.

Deploy `monitoring` before the host ships logs to its groups. `edge-monitoring` has no assets
and names no bootstrap roles, so `cdk deploy application-prod-edge-monitoring` deploys its
template inline to `us-east-1` with the CLI's credentials; that region has no CDK bootstrap.

### Deploying the CDK stacks

Deploy each stack with `cdk deploy` from `infra/`, passing its parameters: `identity` takes the
`CognitoIdentityProvidersCredentialVersion`, the `PostConfirmationSigningCredentialVersion` and
`CognitoTriggersRevision`, a commit the [Deploy workflow](../host/prod/README.md#deploys)
deployed, which published both triggers' zips; `api` takes `OriginVerifyCredentialVersion`.
Cognito invokes the triggers for every sign-up and confirmation, so a trigger that cannot
start fails them all: name only a revision whose host already serves both internal endpoints.
Review each change set; `identity` updates run under its
[stack policy](#production-deletion-protection).

Deleting a stack from the app does not delete it from AWS; a retired stack is torn down
separately once nothing depends on it.

## Release compatibility

These constraints limit which commits a deploy or rollback may move between.

### Fresh database baseline

The [initial business schema](../migrations/20260725090000_initial_business_schema.sql)
is the complete baseline for a fresh database. `bootstrap` creates the roles and applies the
baseline ([first start](../host/prod/README.md#first-start)).

Never edit ledger checksums or mark the baseline applied to bypass the migrator's
ledger validation. An environment with existing business state needs a separately
reviewed preservation or reset plan before adopting this baseline. Subsequent schema
changes use new forward migrations without rewriting applied history.

Address ID tombstones, identity guards and private-resolution erasure/fences are required
by the baseline.

### Email suppression options

Templates from before the configuration set's [suppression options](#email-deliverability) declare
none. Do not deploy `identity` from such a commit: removing the options from the template need not
return the set to the account's settings and may leave it suppressing nothing. After
every deploy or rollback of `identity`, including CloudFormation's own rollback of a failed
update,

```sh
aws sesv2 get-configuration-set --region eu-central-1 --configuration-set-name aura-historia-prod-email
```

must show `SuppressionOptions` with the reasons `BOUNCE` and `COMPLAINT` and a validation
threshold of `MEDIUM`, enabled. If it does not, restore them, then redeploy `identity` from the
current commit:

```sh
aws sesv2 put-configuration-set-suppression-options --region eu-central-1 \
  --configuration-set-name aura-historia-prod-email \
  --suppressed-reasons BOUNCE COMPLAINT \
  --validation-options '{"ConditionThreshold":{"ConditionThresholdEnabled":"ENABLED","OverallConfidenceThreshold":{"ConfidenceVerdictThreshold":"MEDIUM"}}}'
```

### Local Cognito session revocation

Local Cognito session revocation requires all serving API versions to honor the persisted
cutoff. Do not roll back to a version that ignores it while affected JWTs can still be
valid. Keep issuer, API and database clocks synchronized within the 60-second allowance.
The [authentication boundary](http-api-front-door.md#route-and-authentication-boundary)
owns cutoff, provider-failure and out-of-band revocation semantics.

### Content assessment categories

Every serving version must know every category stored in
`product_listing_content_assessments`: readers fail closed on an unknown one, so listing,
search, watchlist and notification reads that touch such a row fail. Do not roll back to a
version that predates a stored category (`NUDITY` was added by
[#2830](https://github.com/aura-historia/backend/issues/2830)) while rows with it exist.
If a rollback is unavoidable, first delete those rows. Their listings then count as
unassessed, so their images stay hidden until assessment runs again.

### Listing facts in saved-search notification payloads

A saved-search notification stores the `price` and `availability` its listing had when it matched in
its payload snapshot, and so in the snapshot of its digest member. Payload decoding rejects
unknown fields: a version that predates these fields cannot read such a notification, so
`GET /v1/me/notifications` and the MCP `listNotifications` fail for the page that holds one, and
digest delivery of the member fails closed into custody. Do not roll back to a version that predates
them while such rows exist; the release restarts `mcp` after the worker, so the old `mcp` can fail the
same way for the moments before it restarts. If a rollback is unavoidable, first remove the fields:

```sql
UPDATE notifications
SET payload = payload #- '{snapshot,price}' #- '{snapshot,availability}'
WHERE kind = 'SEARCH_FILTER_MATCH' AND payload->'snapshot' ?| ARRAY['price', 'availability'];

UPDATE saved_search_digest_members
SET snapshot = snapshot #- '{payload,snapshot,price}' #- '{payload,snapshot,availability}'
WHERE snapshot->'payload'->'snapshot' ?| ARRAY['price', 'availability'];
```

The digest cards of those notifications then show no price or availability.

### Newsletter confirmation outbox

[#2964](https://github.com/aura-historia/backend/issues/2964) sends the newsletter
confirmation email through the external email outbox. It also dropped
`newsletter_subscription_confirmations.send_attempt_status`, which earlier releases read and
write. On the newer schema an earlier release fails newsletter confirmations. Its requests
answer with an error after sending the email, because recording the send fails. This holds
during the deploy that applies the drop, until both API instances run the new image, and
after any rollback to such a release.

Do not roll back past #2964 unless you must, and then roll forward as soon as possible. Run
the SQL below as the database superuser (`compose.sh exec -u postgres postgres psql -d aura`).
Each `ALTER TABLE` waits for an exclusive lock and blocks the table's readers while it
waits, so run `SET lock_timeout = '5s';` first and retry on a timeout.

- Before the rollback, restore the column:

  ```sql
  ALTER TABLE newsletter_subscription_confirmations
      ADD COLUMN IF NOT EXISTS send_attempt_status text NOT NULL DEFAULT 'NOT_ATTEMPTED'
      CONSTRAINT newsletter_subscription_confirmations_send_status_check
          CHECK (send_attempt_status IN (
              'NOT_ATTEMPTED', 'ACCEPTED', 'DEFINITELY_REJECTED', 'ACCEPTANCE_UNKNOWN'
          ));
  ```

- Keep `NEWSLETTER_CONFIRMATION_EMAIL_FROM` and `NEWSLETTER_CONFIRMATION_EMAIL_REPLY_TO` in the
  host's `settings.env` while such a rollback is possible: earlier releases'
  `secrets.sh check` requires them.
- An earlier worker cannot decode `NEWSLETTER_CONFIRMATION` messages and moves their jobs to
  custody. Redrive them after rolling forward
  ([notification recovery](durable-worker-runbook.md#notification-recovery-limits)). An
  email whose challenge an earlier cleanup has since deleted then carries a link that no
  longer works. That is accepted: only a finished message can be erased below.
- An earlier cleanup deletes challenges without erasing their messages, which hold the
  recipient's address, and nothing else erases them. After rolling forward, drop the restored
  column and erase those messages. The final query counts the orphans left by delivery status;
  run the `DELETE` again once none is `PENDING` or `PROCESSING`:

  ```sql
  ALTER TABLE newsletter_subscription_confirmations DROP COLUMN IF EXISTS send_attempt_status;
  DELETE FROM external_email_messages m
  WHERE m.origin_type = 'NEWSLETTER_CONFIRMATION'
    AND NOT EXISTS (SELECT 1 FROM newsletter_subscription_confirmations c
                    WHERE c.confirmation_id = m.origin_id)
    AND NOT EXISTS (SELECT 1 FROM notification_deliveries d
                    WHERE d.external_email_message_id = m.external_email_message_id
                      AND d.status NOT IN ('DELIVERED', 'FAILED'));
  SELECT d.status, count(*)
  FROM external_email_messages m
  LEFT JOIN notification_deliveries d USING (external_email_message_id)
  WHERE m.origin_type = 'NEWSLETTER_CONFIRMATION'
    AND NOT EXISTS (SELECT 1 FROM newsletter_subscription_confirmations c
                    WHERE c.confirmation_id = m.origin_id)
  GROUP BY d.status;
  ```

### Reserved provider slug

[#3337](https://github.com/aura-historia/backend/issues/3337) forbids the ListingSource slug
`in`, which the webapp's provider directory uses. An earlier release still offers `in` first,
so creating a ListingSource named "In" fails with an internal error on the newer schema
instead of falling back to `in-2`. This holds during the deploy and after a rollback; retry
the creation once the new release serves.

## Identity

### Identity setup

Production managed login uses `https://auth.aura-historia.com`. The identity stack
imports an ACM certificate from `us-east-1` and publishes
`CognitoCustomDomainCloudFrontDomainName`; create a DNS-only CNAME from the custom
hostname to that output after provisioning identity. The parent domain must resolve
before Cognito can create the custom domain. Register
`https://auth.aura-historia.com/oauth2/idpresponse` in both Google and Meta. The
retained Amazon Cognito prefix domain can also be registered as a redirect URI;
frontend app callbacks are separate from these provider-to-Cognito redirects.

For federated login, verify the provider's enabled/live use case and required scopes.
Review the pinned provider version in configuration and test hosted sign-in. User-pool/schema/client replacement needs an explicit identity and
callback migration; never silently replace a production pool.

### Disposable email domains

Sign-up refuses an email whose domain, or a parent domain of it, is disposable: a throwaway
mailbox that expires or that anyone can read. The refusal applies to new accounts and new
federated identities only: existing accounts are not checked and keep signing in, but a Google
identity that would link to one is refused. The list lives in
[`src/user-core/disposable-email-domains/`](../src/user-core/disposable-email-domains/):

- `upstream.txt` is the community list
  [disposable-email-domains](https://github.com/disposable-email-domains/disposable-email-domains)
  (CC0), vendored verbatim. Refresh it with `python3 ci/refresh-disposable-email-domains.py`,
  which writes nothing when the download is not a list of domains or drops more than a tenth of
  them; review such a drop, then pass `--allow-shrink`. The
  [Disposable email domains workflow](../.github/workflows/disposable-email-domains.yml) opens an
  issue each month the upstream list has changed.
- `added.txt` holds domains Aura refuses beyond upstream, such as one seen in a sign-up that
  upstream does not list yet; `exempted.txt` holds upstream entries Aura accepts anyway, for a
  false positive. Report either upstream as well.

`cargo test --locked -p user-core disposable_email` fails when a list entry is not a lowercase
ASCII domain or is listed twice, when a common mailbox provider is refused, and when an addition
or exemption is stale after a refresh. A change takes effect when the deploy publishes the
pre-sign-up trigger.

### Federated registration conflicts

Preserve the existing PostgreSQL account.
Verify the losing Cognito profile's exact immutable subject and issuer against
persisted bindings; only a proven unbound profile may be removed under separately
authorized Cognito administration. Never choose a deletion target by email, link
a Facebook collision or delete when binding/identity cannot be established.

## Log levels

Every application process reads `LOG_LEVEL`; production runs at `warn`
([compose project](../host/prod/compose.yaml)), except the one-shot `ops`, `migrate` and
`bootstrap` runs, whose reports are info events. Spans stay at INFO, so a WARN or ERROR line keeps
its request and correlation IDs. Consent evidence stays at INFO whatever the level. Raise a level for one service by changing its `LOG_LEVEL` and recreating it.
Container logs go to CloudWatch Logs, one group per service, and Docker keeps a local copy for
`compose.sh logs <service>` ([logs](../host/prod/README.md#logs)).

The Cognito triggers log in Lambda's JSON format with system level `WARN` and filter themselves at
`warn` ([trigger logging](../infra/src/constructs/lambda-logging.ts)); their groups keep seven
days. The two consent-evidence groups never expire. The host ships the crawler's journal to
its own group, kept seven days, at the crawler's `LOG_LEVEL` ([crawler logs](../host/prod/README.md#crawler-logs)).

## Scheduled work

Host timers run the scheduled `ops` commands ([schedule](../host/prod/README.md#scheduled-jobs)):
expired-data cleanup and recovery hourly, FX capture twice a day and
[periodic saved-filter matching](events/flow.md#periodic-saved-filter-matching) once a day. A job
never starts the stack and never runs twice at once; a started timer is not completed work, so
read the unit's exit status and the command's JSON report. Periodic matching stops itself after
two hours; its [recovery checks](durable-worker-runbook.md#periodic-matching-recovery) inspect
what a run completed. Before a new database serves traffic, run `ops fx-refresh` once, since
listing reads need a persisted FX snapshot, and `ops backend-cleanup` once, for the public
catalogue overview and the admin overview statistics.

The [public catalogue overview](swagger.yaml), the per-ListingSource statistics of the
[admin ListingSource overview](swagger.yaml) and the saved-search match and watchlist alert
statistics of the admin saved-search and watchlist overviews are rebuildable PostgreSQL
calculations. The hourly cleanup recalculates each in one of its last steps once its stored
calculation is at least 5 h 45 min old by the database clock, so each full scan of the listings,
saved-search matches or notifications runs about every six hours under its own statement
timeout. Reads never aggregate those tables: a failed refresh keeps serving the previous
calculation, fails the run and is retried on the next one while still due. Until its first
calculation, a new database answers `503` for the public overview and omits the stored part
(`listingStatistics`, `matchStatistics`, `alerts`) from the admin ones. Refresh duration grows
with the data; watch each step's logged duration against its statement timeout before the data
outgrows it, because a refresh that keeps timing out repeats its scan every hour.

The `history` and `trends` of the admin overviews are different: each closed UTC day's figures
are recorded once and are **not rebuildable**, since past levels such as active users cannot be
derived again from current state; only the database backups keep them. The first step of every
hourly cleanup records the day before the database's current UTC day unless it is already
recorded, so later runs that day do nothing and recorders never double-count. It runs first to
keep each day's levels close to midnight, and reads the large tables only along their creation
indexes or the ProductListing estimate and sample, never whole. A failed record fails the run
and is retried hourly, but only until the next midnight: a day no run recorded stays missing,
and the history shows the gap rather than a zero. Its cost grows with the saved-search matches
of the last 30 days, so watch the step's logged duration against its 300-second statement
timeout: a record that keeps timing out loses every day until it is made cheaper.

## Rebuilding OpenSearch

OpenSearch is a rebuildable projection and is not backed up. Rebuild it from PostgreSQL with
`ops reproject-all`, into an isolated index generation where practical; the
[projection runbook](durable-worker-runbook.md#projection-fences-and-rebuild) owns the
procedure, its fences and catch-up, and [OpenSearch operations](opensearch-stage.md) own the
cluster, its security configuration and index assets.

## Rollback and stack recovery

An application rollback is a deploy of an earlier commit ([deploys](../host/prod/README.md#deploys)).
It does not undo SQL, jobs, provider effects or search changes: migrations are meant to only
expand the schema (check [release compatibility](#release-compatibility) for exceptions), and
a reviewed forward fix is the remedy when older code is incompatible. There is no
database rollback framework. Restore the database only from pgBackRest
([restore](../host/prod/README.md#restore)), after a restore check, never by rebuilding an older
source.

A failed, in-progress, rollback-failed or incomplete-import stack needs operator CloudFormation
recovery before the next `cdk deploy`. A usable `UPDATE_ROLLBACK_COMPLETE` or `IMPORT_COMPLETE`
stack may be deployed after inspecting resource ownership and completeness; status alone does not
prove readiness. Failed creation cannot simply be updated. Inventory retained buckets, log groups,
secrets and SES configuration sets before cleanup or import; never delete or import them to get a
deployment through. Stage-owned email configuration-set recovery is documented in
[marketing consent](marketing-consent.md#operations-and-recovery); check the set's
[suppression options](#email-suppression-options) after any `identity` rollback.

Cognito schema additions are **forward-only**: custom attributes cannot be removed
or redefined after creation, including during CloudFormation rollback. Retain the
existing pool and permanent attributes; do not delete/replace it to unblock a
deployment. For an irreversible schema rollback failure, inspect rollback events and
continue rollback with only the minimum confirmed rollback-failed resource skipped.
Skipping does not reconcile live state: review and deploy a forward template that
retains the permanent schema before considering recovery complete. A cancelled
forward update alone is not grounds to skip a resource.

Preserve job and outbox custody under [controlled recovery](durable-worker-runbook.md#failure-custody-and-controlled-redrive);
never delete custody to get a deploy through.
