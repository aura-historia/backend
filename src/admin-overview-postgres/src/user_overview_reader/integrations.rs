//! The third-party apps Users connected through OAuth client metadata documents, mapped from
//! the user overview row.

use super::UserOverviewRow;
use crate::row_mapping::{AdminOverviewRowMappingError, count};
use admin_overview_service::use_cases::get_admin_user_overview::{
    AdminIntegrationUsers, AdminUserIntegrations,
};

pub(super) fn integrations(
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

#[cfg(test)]
mod tests {
    use super::*;

    const USERS: u64 = 6;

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
            ..Default::default()
        }
    }

    #[test]
    fn should_map_integrations_and_derive_users_without_one() {
        let integrations = integrations(USERS, &with_integrations())
            .unwrap_or_else(|error| panic!("integrations mapping failed: {error}"));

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
            assert!(integrations(USERS, &invalid).is_err());
        }
    }
}
