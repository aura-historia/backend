//! Exact counts of the current Users for the admin user overview, read live: every figure
//! comes from the `users` table and per-user lookups along its indexes.

use crate::row_mapping::{AdminOverviewRowMappingError, count, country, windows};
use admin_overview_service::{
    ports::{AdminOverviewReadError, AdminUserOverviewReader, AdminUserOverviewReaderFactory},
    use_cases::{
        get_admin_overview::{AdminOverviewUserRoleCounts, AdminOverviewUserTierCounts},
        get_admin_user_overview::{
            ADMIN_USER_OVERVIEW_LISTED_INTEGRATIONS, AdminBrowsingDestinationCounts,
            AdminCountryCount, AdminCurrencyCount, AdminIntegrationUsers, AdminLanguageCount,
            AdminMeasurementUnitCounts, AdminUserAccounts, AdminUserDeletions, AdminUserEngagement,
            AdminUserIntegrations, AdminUserMarketingConsent, AdminUserOverview,
            AdminUserPreferences,
        },
    },
};
use application::error::box_error;
use localization::Language;
use money::Currency;
use platform_postgres::SqlxTransaction;
use std::cmp::Reverse;

// One statement, so every part comes from one snapshot and the documented sums hold. Windows
// count hours before the statement, which keeps the session time zone out of them. A user's
// marketing consent counts as granted or withdrawn in a window when its current value last
// changed then. Account deletions keep their provider-deletion row after the user is removed.
// The per-code lists aggregate into parallel arrays ordered by code. An integration is the host
// of a connection's `client_id`, a canonical HTTPS URL with a path; a user counts once per host,
// however many of its clients they connected, and signed up through it when a connection was
// made within an hour of the account. `$1` limits the listed integrations.
const USER_OVERVIEW_SQL: &str = r#"
WITH
user_counts AS (
    SELECT
        COUNT(*)::bigint AS total,
        COUNT(*) FILTER (WHERE tier = 'FREE')::bigint AS free,
        COUNT(*) FILTER (WHERE tier = 'PRO')::bigint AS pro,
        COUNT(*) FILTER (WHERE tier = 'ULTIMATE')::bigint AS ultimate,
        COUNT(*) FILTER (WHERE role = 'USER')::bigint AS role_user,
        COUNT(*) FILTER (WHERE role = 'ADMIN')::bigint AS role_admin,
        COUNT(*) FILTER (WHERE suspended)::bigint AS suspended,
        COUNT(*) FILTER (WHERE tier <> 'FREE')::bigint AS paying,
        COUNT(*) FILTER (WHERE tier = 'FREE' AND stripe_customer_id IS NOT NULL)::bigint AS stripe_customers_on_free,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '24 hours')::bigint AS signups_last_24_hours,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '168 hours')::bigint AS signups_last_7_days,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '720 hours')::bigint AS signups_last_30_days,
        COUNT(*) FILTER (WHERE marketing_email_consent)::bigint AS with_consent,
        COUNT(*) FILTER (WHERE marketing_email_consent AND tier = 'FREE')::bigint AS free_with_consent,
        COUNT(*) FILTER (WHERE marketing_email_consent AND tier = 'PRO')::bigint AS pro_with_consent,
        COUNT(*) FILTER (WHERE marketing_email_consent AND tier = 'ULTIMATE')::bigint AS ultimate_with_consent,
        COUNT(*) FILTER (WHERE marketing_email_consent AND marketing_email_consent_changed_at > statement_timestamp() - interval '24 hours')::bigint AS consent_granted_last_24_hours,
        COUNT(*) FILTER (WHERE marketing_email_consent AND marketing_email_consent_changed_at > statement_timestamp() - interval '168 hours')::bigint AS consent_granted_last_7_days,
        COUNT(*) FILTER (WHERE marketing_email_consent AND marketing_email_consent_changed_at > statement_timestamp() - interval '720 hours')::bigint AS consent_granted_last_30_days,
        COUNT(*) FILTER (WHERE NOT marketing_email_consent AND marketing_email_consent_changed_at > statement_timestamp() - interval '24 hours')::bigint AS consent_withdrawn_last_24_hours,
        COUNT(*) FILTER (WHERE NOT marketing_email_consent AND marketing_email_consent_changed_at > statement_timestamp() - interval '168 hours')::bigint AS consent_withdrawn_last_7_days,
        COUNT(*) FILTER (WHERE NOT marketing_email_consent AND marketing_email_consent_changed_at > statement_timestamp() - interval '720 hours')::bigint AS consent_withdrawn_last_30_days,
        COUNT(*) FILTER (WHERE language IS NULL)::bigint AS without_language,
        COUNT(*) FILTER (WHERE currency IS NULL)::bigint AS without_currency,
        COUNT(*) FILTER (WHERE measurement_unit = 'METRIC')::bigint AS metric,
        COUNT(*) FILTER (WHERE measurement_unit = 'IMPERIAL')::bigint AS imperial,
        COUNT(*) FILTER (WHERE measurement_unit IS NULL)::bigint AS without_measurement_unit,
        COUNT(*) FILTER (WHERE show_unassessed_or_sensitive_content)::bigint AS showing_sensitive_content
    FROM users
),
user_features AS (
    SELECT
        EXISTS (
            SELECT 1 FROM product_listing_watchlist entry
            WHERE entry.user_id = account.user_id AND entry.state = 'ACTIVE'
        ) AS watching,
        EXISTS (
            SELECT 1 FROM search_filters saved_search
            WHERE saved_search.user_id = account.user_id AND saved_search.state = 'ACTIVE'
        ) AS searching,
        EXISTS (
            SELECT 1 FROM access_tokens token
            WHERE token.user_id = account.user_id
              AND token.origin = 'USER'
              AND (token.expires_at IS NULL OR token.expires_at > statement_timestamp())
        ) AS holding_personal_token
    FROM users account
),
engagement_counts AS (
    SELECT
        COUNT(*) FILTER (WHERE watching)::bigint AS with_active_watchlist,
        COUNT(*) FILTER (WHERE searching)::bigint AS with_active_search_filter,
        COUNT(*) FILTER (WHERE watching AND searching)::bigint AS with_both,
        COUNT(*) FILTER (WHERE NOT watching AND NOT searching)::bigint AS with_neither,
        COUNT(*) FILTER (WHERE holding_personal_token)::bigint AS with_personal_access_token
    FROM user_features
),
user_integrations AS (
    SELECT
        connection.user_id,
        substring(connection.client_id FROM '^https://([^/]+)/') AS host,
        bool_or(connection.last_used > statement_timestamp() - interval '168 hours') AS used_recently,
        bool_or(connection.created <= account.created + interval '1 hour') AS signed_up_through
    FROM oauth_connections connection
    JOIN users account ON account.user_id = connection.user_id
    GROUP BY connection.user_id, host
),
integration_user_counts AS (
    SELECT
        COUNT(*)::bigint AS with_integration,
        COUNT(*) FILTER (WHERE used_recently)::bigint AS with_integration_used_last_7_days,
        COUNT(*) FILTER (WHERE integrations > 1)::bigint AS with_multiple_integrations
    FROM (
        SELECT user_id, COUNT(*) AS integrations, bool_or(used_recently) AS used_recently
        FROM user_integrations
        GROUP BY user_id
    ) users_with_integrations
),
integration_names AS (
    SELECT DISTINCT ON (host) host, client_name
    FROM (
        SELECT substring(client_id FROM '^https://([^/]+)/') AS host, client_id, client_name, last_used
        FROM oauth_connections
    ) named
    ORDER BY host, last_used DESC, client_id
),
integrations AS (
    SELECT
        host,
        COUNT(*)::bigint AS users,
        COUNT(*) FILTER (WHERE used_recently)::bigint AS used_last_7_days,
        COUNT(*) FILTER (WHERE signed_up_through)::bigint AS signed_up_through,
        row_number() OVER (ORDER BY COUNT(*) DESC, host) AS rank
    FROM user_integrations
    GROUP BY host
),
integration_lists AS (
    SELECT
        COALESCE(array_agg(integrations.host ORDER BY rank) FILTER (WHERE rank <= $1), '{}') AS integration_hosts,
        COALESCE(array_agg(integration_names.client_name ORDER BY rank) FILTER (WHERE rank <= $1), '{}') AS integration_names,
        COALESCE(array_agg(users ORDER BY rank) FILTER (WHERE rank <= $1), '{}') AS integration_users,
        COALESCE(array_agg(used_last_7_days ORDER BY rank) FILTER (WHERE rank <= $1), '{}') AS integration_used_last_7_days,
        COALESCE(array_agg(signed_up_through ORDER BY rank) FILTER (WHERE rank <= $1), '{}') AS integration_signed_up_through,
        COUNT(*) FILTER (WHERE rank > $1)::bigint AS unlisted_integrations
    FROM integrations
    LEFT JOIN integration_names ON integration_names.host IS NOT DISTINCT FROM integrations.host
),
language_counts AS (
    SELECT
        COALESCE(array_agg(language ORDER BY language), '{}') AS language_codes,
        COALESCE(array_agg(users ORDER BY language), '{}') AS language_users
    FROM (SELECT language, COUNT(*)::bigint AS users FROM users WHERE language IS NOT NULL GROUP BY language) languages
),
currency_counts AS (
    SELECT
        COALESCE(array_agg(currency ORDER BY currency), '{}') AS currency_codes,
        COALESCE(array_agg(users ORDER BY currency), '{}') AS currency_users
    FROM (SELECT currency, COUNT(*)::bigint AS users FROM users WHERE currency IS NOT NULL GROUP BY currency) currencies
),
destination_counts AS (
    SELECT
        (
            SELECT COUNT(*) FROM user_browsing_destinations WHERE address_id IS NOT NULL
        )::bigint AS browsing_from_address,
        COALESCE(array_agg(country ORDER BY country), '{}') AS destination_countries,
        COALESCE(array_agg(users ORDER BY country), '{}') AS destination_country_users
    FROM (
        SELECT country, COUNT(*)::bigint AS users
        FROM user_browsing_destinations
        WHERE country IS NOT NULL
        GROUP BY country
    ) countries
),
deletion_counts AS (
    SELECT
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '24 hours')::bigint AS deleted_last_24_hours,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '168 hours')::bigint AS deleted_last_7_days,
        COUNT(*) FILTER (WHERE created > statement_timestamp() - interval '720 hours')::bigint AS deleted_last_30_days,
        COUNT(*) FILTER (WHERE completed_at IS NULL)::bigint AS provider_deletion_pending
    FROM user_identity_deletions
)
SELECT *
FROM user_counts
CROSS JOIN engagement_counts
CROSS JOIN integration_user_counts
CROSS JOIN integration_lists
CROSS JOIN language_counts
CROSS JOIN currency_counts
CROSS JOIN destination_counts
CROSS JOIN deletion_counts
"#;

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxAdminUserOverviewReaderFactory;

impl SqlxAdminUserOverviewReaderFactory {
    pub fn new() -> Self {
        Self
    }
}

impl AdminUserOverviewReaderFactory<SqlxTransaction> for SqlxAdminUserOverviewReaderFactory {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl AdminUserOverviewReader + 'tx {
        SqlxAdminUserOverviewReader {
            connection: tx.connection(),
        }
    }
}

struct SqlxAdminUserOverviewReader<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[async_trait::async_trait]
impl AdminUserOverviewReader for SqlxAdminUserOverviewReader<'_> {
    async fn read_user_overview(&mut self) -> Result<AdminUserOverview, AdminOverviewReadError> {
        let row = sqlx::query_as::<_, UserOverviewRow>(USER_OVERVIEW_SQL)
            .bind(i64::from(ADMIN_USER_OVERVIEW_LISTED_INTEGRATIONS))
            .fetch_one(&mut *self.connection)
            .await
            .map_err(|source| AdminOverviewReadError::TemporarilyUnavailable {
                source: box_error(source),
            })?;
        AdminUserOverview::try_from(row).map_err(|source| {
            AdminOverviewReadError::InvalidReadModel {
                source: box_error(source),
            }
        })
    }
}

#[derive(Debug, Default, sqlx::FromRow)]
struct UserOverviewRow {
    total: i64,
    free: i64,
    pro: i64,
    ultimate: i64,
    role_user: i64,
    role_admin: i64,
    suspended: i64,
    paying: i64,
    stripe_customers_on_free: i64,
    signups_last_24_hours: i64,
    signups_last_7_days: i64,
    signups_last_30_days: i64,
    with_consent: i64,
    free_with_consent: i64,
    pro_with_consent: i64,
    ultimate_with_consent: i64,
    consent_granted_last_24_hours: i64,
    consent_granted_last_7_days: i64,
    consent_granted_last_30_days: i64,
    consent_withdrawn_last_24_hours: i64,
    consent_withdrawn_last_7_days: i64,
    consent_withdrawn_last_30_days: i64,
    without_language: i64,
    without_currency: i64,
    metric: i64,
    imperial: i64,
    without_measurement_unit: i64,
    showing_sensitive_content: i64,
    with_active_watchlist: i64,
    with_active_search_filter: i64,
    with_both: i64,
    with_neither: i64,
    with_personal_access_token: i64,
    with_integration: i64,
    with_integration_used_last_7_days: i64,
    with_multiple_integrations: i64,
    integration_hosts: Vec<Option<String>>,
    integration_names: Vec<Option<String>>,
    integration_users: Vec<i64>,
    integration_used_last_7_days: Vec<i64>,
    integration_signed_up_through: Vec<i64>,
    unlisted_integrations: i64,
    language_codes: Vec<String>,
    language_users: Vec<i64>,
    currency_codes: Vec<String>,
    currency_users: Vec<i64>,
    browsing_from_address: i64,
    destination_countries: Vec<String>,
    destination_country_users: Vec<i64>,
    deleted_last_24_hours: i64,
    deleted_last_7_days: i64,
    deleted_last_30_days: i64,
    provider_deletion_pending: i64,
}

impl TryFrom<UserOverviewRow> for AdminUserOverview {
    type Error = AdminOverviewRowMappingError;

    fn try_from(row: UserOverviewRow) -> Result<Self, Self::Error> {
        let total = count("total", row.total)?;
        let integrations = integrations(total, &row)?;
        let with_consent = count("with_consent", row.with_consent)?;
        let browsing_from_address = count("browsing_from_address", row.browsing_from_address)?;
        let by_country = code_counts(
            "destination_countries",
            row.destination_countries,
            row.destination_country_users,
            country,
        )?;
        let located = by_country.iter().map(|(_, users)| users).sum::<u64>();
        let none = total.checked_sub(browsing_from_address + located).ok_or(
            AdminOverviewRowMappingError::Measure {
                field: "browsing_destinations",
                reason: "more destinations than users",
            },
        )?;
        Ok(Self {
            accounts: AdminUserAccounts {
                total,
                by_tier: AdminOverviewUserTierCounts {
                    free: count("free", row.free)?,
                    pro: count("pro", row.pro)?,
                    ultimate: count("ultimate", row.ultimate)?,
                },
                by_role: AdminOverviewUserRoleCounts {
                    user: count("role_user", row.role_user)?,
                    admin: count("role_admin", row.role_admin)?,
                },
                suspended: count("suspended", row.suspended)?,
                paying: count("paying", row.paying)?,
                stripe_customers_on_free: count(
                    "stripe_customers_on_free",
                    row.stripe_customers_on_free,
                )?,
                signups: windows(
                    "signups",
                    row.signups_last_24_hours,
                    row.signups_last_7_days,
                    row.signups_last_30_days,
                )?,
            },
            marketing_consent: AdminUserMarketingConsent {
                with_consent,
                without_consent: total.checked_sub(with_consent).ok_or(
                    AdminOverviewRowMappingError::Measure {
                        field: "with_consent",
                        reason: "more consents than users",
                    },
                )?,
                with_consent_by_tier: AdminOverviewUserTierCounts {
                    free: count("free_with_consent", row.free_with_consent)?,
                    pro: count("pro_with_consent", row.pro_with_consent)?,
                    ultimate: count("ultimate_with_consent", row.ultimate_with_consent)?,
                },
                granted: windows(
                    "consent_granted",
                    row.consent_granted_last_24_hours,
                    row.consent_granted_last_7_days,
                    row.consent_granted_last_30_days,
                )?,
                withdrawn: windows(
                    "consent_withdrawn",
                    row.consent_withdrawn_last_24_hours,
                    row.consent_withdrawn_last_7_days,
                    row.consent_withdrawn_last_30_days,
                )?,
            },
            engagement: AdminUserEngagement {
                with_active_watchlist: count("with_active_watchlist", row.with_active_watchlist)?,
                with_active_search_filter: count(
                    "with_active_search_filter",
                    row.with_active_search_filter,
                )?,
                with_both: count("with_both", row.with_both)?,
                with_neither: count("with_neither", row.with_neither)?,
                with_personal_access_token: count(
                    "with_personal_access_token",
                    row.with_personal_access_token,
                )?,
            },
            integrations,
            preferences: AdminUserPreferences {
                by_language: code_counts(
                    "language_codes",
                    row.language_codes,
                    row.language_users,
                    |code| Language::from_code(code).ok_or(invalid_code("language_codes")),
                )?
                .into_iter()
                .map(|(language, users)| AdminLanguageCount { language, users })
                .collect(),
                without_language: count("without_language", row.without_language)?,
                by_currency: code_counts(
                    "currency_codes",
                    row.currency_codes,
                    row.currency_users,
                    |code| Currency::from_code(code).ok_or(invalid_code("currency_codes")),
                )?
                .into_iter()
                .map(|(currency, users)| AdminCurrencyCount { currency, users })
                .collect(),
                without_currency: count("without_currency", row.without_currency)?,
                by_measurement_unit: AdminMeasurementUnitCounts {
                    metric: count("metric", row.metric)?,
                    imperial: count("imperial", row.imperial)?,
                },
                without_measurement_unit: count(
                    "without_measurement_unit",
                    row.without_measurement_unit,
                )?,
                browsing_destination: AdminBrowsingDestinationCounts {
                    address: browsing_from_address,
                    by_country: by_country
                        .into_iter()
                        .map(|(country, users)| AdminCountryCount { country, users })
                        .collect(),
                    none,
                },
                showing_sensitive_content: count(
                    "showing_sensitive_content",
                    row.showing_sensitive_content,
                )?,
            },
            deletions: AdminUserDeletions {
                deleted: windows(
                    "deleted",
                    row.deleted_last_24_hours,
                    row.deleted_last_7_days,
                    row.deleted_last_30_days,
                )?,
                provider_deletion_pending: count(
                    "provider_deletion_pending",
                    row.provider_deletion_pending,
                )?,
            },
        })
    }
}

fn integrations(
    users: u64,
    row: &UserOverviewRow,
) -> Result<AdminUserIntegrations, AdminOverviewRowMappingError> {
    let listed = row.integration_hosts.len();
    if [
        row.integration_names.len(),
        row.integration_users.len(),
        row.integration_used_last_7_days.len(),
        row.integration_signed_up_through.len(),
    ]
    .iter()
    .any(|&len| len != listed)
    {
        return Err(invalid_integrations("columns differ in length"));
    }
    let with_integration = count("with_integration", row.with_integration)?;
    let mut by_integration = Vec::with_capacity(listed);
    for index in 0..listed {
        let integration = AdminIntegrationUsers {
            host: integration_host(row.integration_hosts[index].as_deref())?,
            name: integration_name(row.integration_names[index].as_deref())?,
            users: count("integration_users", row.integration_users[index])?,
            used_last_7_days: count(
                "integration_used_last_7_days",
                row.integration_used_last_7_days[index],
            )?,
            signed_up_through: count(
                "integration_signed_up_through",
                row.integration_signed_up_through[index],
            )?,
        };
        if integration.users == 0
            || integration.users > with_integration
            || integration.used_last_7_days > integration.users
            || integration.signed_up_through > integration.users
        {
            return Err(invalid_integrations("counts of an integration disagree"));
        }
        by_integration.push(integration);
    }
    let with_integration_used_last_7_days = count(
        "with_integration_used_last_7_days",
        row.with_integration_used_last_7_days,
    )?;
    let with_multiple_integrations =
        count("with_multiple_integrations", row.with_multiple_integrations)?;
    if with_integration_used_last_7_days > with_integration
        || with_multiple_integrations > with_integration
    {
        return Err(invalid_integrations(
            "more than the users with an integration",
        ));
    }
    Ok(AdminUserIntegrations {
        with_integration,
        with_integration_used_last_7_days,
        with_multiple_integrations,
        without_integration: users
            .checked_sub(with_integration)
            .ok_or(invalid_integrations(
                "more users with an integration than users",
            ))?,
        by_integration,
        unlisted_integrations: count("unlisted_integrations", row.unlisted_integrations)?,
    })
}

/// The host of a canonical `client_id` URL: a lowercase domain name.
fn integration_host(host: Option<&str>) -> Result<String, AdminOverviewRowMappingError> {
    match host {
        Some(host)
            if !host.is_empty()
                && host.len() <= 253
                && host.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || byte == b'.'
                        || byte == b'-'
                }) =>
        {
            Ok(host.to_owned())
        }
        _ => Err(invalid_integrations("client_id without a domain host")),
    }
}

/// A client name as approval validates it: at most 128 characters, no control characters.
fn integration_name(name: Option<&str>) -> Result<String, AdminOverviewRowMappingError> {
    match name {
        Some(name) if name.chars().count() <= 128 && !name.chars().any(char::is_control) => {
            Ok(name.to_owned())
        }
        _ => Err(invalid_integrations("invalid client name")),
    }
}

fn invalid_integrations(reason: &'static str) -> AdminOverviewRowMappingError {
    AdminOverviewRowMappingError::Measure {
        field: "integrations",
        reason,
    }
}

/// Parallel arrays of codes and their counts, parsed and ordered by most first; equal counts
/// keep the code order of the arrays.
fn code_counts<T>(
    field: &'static str,
    codes: Vec<String>,
    counts: Vec<i64>,
    parse: impl Fn(&str) -> Result<T, AdminOverviewRowMappingError>,
) -> Result<Vec<(T, u64)>, AdminOverviewRowMappingError> {
    if codes.len() != counts.len() {
        return Err(AdminOverviewRowMappingError::Measure {
            field,
            reason: "codes and counts differ in length",
        });
    }
    let mut parsed = codes
        .iter()
        .zip(counts)
        .map(|(code, value)| Ok((parse(code)?, count(field, value)?)))
        .collect::<Result<Vec<_>, AdminOverviewRowMappingError>>()?;
    parsed.sort_by_key(|(_, value)| Reverse(*value));
    Ok(parsed)
}

fn invalid_code(field: &'static str) -> AdminOverviewRowMappingError {
    AdminOverviewRowMappingError::Measure {
        field,
        reason: "unknown persisted code",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use admin_overview_service::AdminWindowCounts;
    use geo::CountryCode;

    fn row() -> UserOverviewRow {
        UserOverviewRow {
            total: 6,
            with_consent: 2,
            browsing_from_address: 1,
            language_codes: vec!["de".to_owned(), "en".to_owned()],
            language_users: vec![1, 3],
            currency_codes: vec!["EUR".to_owned()],
            currency_users: vec![2],
            destination_countries: vec!["AT".to_owned(), "DE".to_owned()],
            destination_country_users: vec![2, 2],
            signups_last_24_hours: 1,
            signups_last_7_days: 2,
            signups_last_30_days: 2,
            ..Default::default()
        }
    }

    #[test]
    fn should_order_code_counts_by_most_users_and_derive_remaining_users() {
        let overview = AdminUserOverview::try_from(row())
            .unwrap_or_else(|error| panic!("user overview mapping failed: {error}"));

        assert_eq!(
            vec![
                AdminLanguageCount {
                    language: Language::En,
                    users: 3,
                },
                AdminLanguageCount {
                    language: Language::De,
                    users: 1,
                },
            ],
            overview.preferences.by_language
        );
        assert_eq!(
            vec![AdminCurrencyCount {
                currency: Currency::Eur,
                users: 2,
            }],
            overview.preferences.by_currency
        );
        let destination = overview.preferences.browsing_destination;
        assert_eq!(
            vec![
                AdminCountryCount {
                    country: CountryCode::AUT,
                    users: 2,
                },
                AdminCountryCount {
                    country: CountryCode::DEU,
                    users: 2,
                },
            ],
            destination.by_country
        );
        assert_eq!((1, 1), (destination.address, destination.none));
        assert_eq!(4, overview.marketing_consent.without_consent);
        assert_eq!(
            AdminWindowCounts {
                last_24_hours: 1,
                last_7_days: 2,
                last_30_days: 2,
            },
            overview.accounts.signups
        );
    }

    fn with_integrations() -> UserOverviewRow {
        UserOverviewRow {
            with_integration: 2,
            with_integration_used_last_7_days: 1,
            with_multiple_integrations: 1,
            integration_hosts: vec![Some("claude.ai".to_owned()), Some("chatgpt.com".to_owned())],
            integration_names: vec![Some("Claude".to_owned()), Some("ChatGPT".to_owned())],
            integration_users: vec![2, 1],
            integration_used_last_7_days: vec![0, 1],
            integration_signed_up_through: vec![0, 1],
            unlisted_integrations: 3,
            ..row()
        }
    }

    #[test]
    fn should_map_integrations_and_derive_users_without_one() {
        let integrations = AdminUserOverview::try_from(with_integrations())
            .unwrap_or_else(|error| panic!("user overview mapping failed: {error}"))
            .integrations;

        assert_eq!(
            (2, 4, 3),
            (
                integrations.with_integration,
                integrations.without_integration,
                integrations.unlisted_integrations
            )
        );
        assert_eq!(
            vec!["claude.ai", "chatgpt.com"],
            integrations
                .by_integration
                .iter()
                .map(|integration| integration.host.as_str())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn should_reject_integrations_that_no_valid_state_yields() {
        for invalid in [
            UserOverviewRow {
                integration_hosts: vec![None, Some("chatgpt.com".to_owned())],
                ..with_integrations()
            },
            UserOverviewRow {
                integration_hosts: vec![
                    Some("Claude.AI".to_owned()),
                    Some("chatgpt.com".to_owned()),
                ],
                ..with_integrations()
            },
            UserOverviewRow {
                integration_names: vec![Some("Claude".to_owned())],
                ..with_integrations()
            },
            UserOverviewRow {
                integration_names: vec![Some("Claude\n".to_owned()), Some("ChatGPT".to_owned())],
                ..with_integrations()
            },
            UserOverviewRow {
                integration_users: vec![3, 1],
                ..with_integrations()
            },
            UserOverviewRow {
                integration_signed_up_through: vec![0, 2],
                ..with_integrations()
            },
            UserOverviewRow {
                with_integration: 7,
                ..with_integrations()
            },
            UserOverviewRow {
                with_multiple_integrations: 3,
                ..with_integrations()
            },
        ] {
            assert!(AdminUserOverview::try_from(invalid).is_err());
        }
    }

    #[test]
    fn should_reject_user_counts_that_no_valid_state_yields() {
        for invalid in [
            UserOverviewRow {
                with_consent: 7,
                ..row()
            },
            UserOverviewRow {
                browsing_from_address: 3,
                ..row()
            },
            UserOverviewRow {
                language_codes: vec!["xx".to_owned(), "en".to_owned()],
                ..row()
            },
            UserOverviewRow {
                currency_users: vec![],
                ..row()
            },
            UserOverviewRow {
                destination_countries: vec!["XX".to_owned(), "DE".to_owned()],
                ..row()
            },
            UserOverviewRow {
                signups_last_24_hours: 3,
                ..row()
            },
            UserOverviewRow {
                suspended: -1,
                ..row()
            },
        ] {
            assert!(AdminUserOverview::try_from(invalid).is_err());
        }
    }
}
