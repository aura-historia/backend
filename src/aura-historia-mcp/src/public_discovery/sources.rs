use super::{anonymous_context, errors, read_policy};
use crate::{InvocationContext, OperationDefinition, OperationError, RegistryError};
use application::error::static_error;
use aura_historia_contracts::listing_sources::{
    GetPublicListingSourceBySlugData, PublicListingSourceProfileData,
    PublicListingSourceSearchCollectionData, SearchPublicListingSourcesData,
    coverage::PublicListingSourceCoverageData, cursor::encode_continuation,
};
use aura_historia_runtime::{PublicListingSourceReadBudget, PublicListingSources};
use schemars::JsonSchema;
use serde::Deserialize;
use std::future::Future;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CoverageArguments {}

pub(super) fn operations(
    services: PublicListingSources,
    budget: PublicListingSourceReadBudget,
) -> Result<Vec<OperationDefinition>, RegistryError> {
    let detail_budget = budget.clone();
    let coverage_budget = budget.clone();
    let search = OperationDefinition::new(
        "searchPublicListingSources",
        "Search listing sources",
        "Search the providers whose listings Aura Historia indexes (dealers, auction houses, marketplaces and auction platforms) by name, and narrow them by type, by the country or subdivision where they are located and, with ingested true, to the providers Aura Historia monitors (false: only those it does not). Without a query it browses all providers alphabetically; a query too short to match returns no results. Each provider has its type and, when known, its country and subdivision. Returns 1 to 50 providers per page (default 21) and total, the exact number of matching providers on all pages; pass the returned searchAfter unchanged, with the same query, filters and size, to get the next page.",
        read_policy(),
        move |input: SearchPublicListingSourcesData, invocation| {
            let search = services.search.clone();
            let budget = budget.clone();
            async move {
                let request = input
                    .try_into()
                    .map_err(|source| OperationError::InvalidArguments(Box::new(source)))?;
                let result = execute(
                    &budget,
                    &invocation,
                    search.execute(&invocation.operation, request),
                )
                .await?
                .map_err(errors::search)?;
                let search_after = result
                    .continuation
                    .as_ref()
                    .map(encode_continuation)
                    .transpose()
                    .map_err(|source| OperationError::Internal(Box::new(source)))?;
                Ok(PublicListingSourceSearchCollectionData::new(
                    result,
                    search_after,
                ))
            }
        },
    )?;
    let detail = OperationDefinition::new(
        "getPublicListingSourceBySlug",
        "Get listing source",
        "Get the public profile of one provider (a dealer, auction house, marketplace or auction platform) by its listingSourceSlugId, the last segment of an Aura Historia provider page URL (/providers/{slug}): name, type, country and subdivision where it is located, operator, website, image and, when known, its location (country, subdivision, site roles, and a point for business premises and for a dealer's other sites except mail-only addresses; show `location.attribution` next to it when present).",
        read_policy(),
        move |input: GetPublicListingSourceBySlugData, invocation| {
            let get = services.get_by_slug.clone();
            let budget = detail_budget.clone();
            async move {
                let request = input
                    .try_into()
                    .map_err(|source| OperationError::InvalidArguments(Box::new(source)))?;
                let result = execute(
                    &budget,
                    &invocation,
                    get.execute(&invocation.operation, request),
                )
                .await?
                .map_err(errors::detail)?;
                Ok(PublicListingSourceProfileData::from(result))
            }
        },
    )?;
    let coverage = OperationDefinition::new(
        "getPublicListingSourceCoverage",
        "Get listing source coverage",
        "Count the providers Aura Historia monitors (those searchPublicListingSources returns with ingested true) by type and by where they are located: in total, per country (ISO 3166-1 alpha-2) and, within each country, per subdivision (ISO 3166-2), each with the providers whose location is not known at that level. Every type is present, zeros included. A country with an estimate also carries estimatedEligible, Aura Historia's estimate of how many eligible providers of each type it has, with a type omitted while it is not estimated, and estimatedAt; both are omitted for a country without one. A count divided by a nonzero estimate is the share covered and can exceed 1; an estimate of 0 has no share. Only countries with at least one provider or an estimate, and subdivisions with at least one provider, are listed. Each count equals the total of searchPublicListingSources with ingested true and the same type, country and, for a subdivision, subdivision, as of asOf; a provider whose location gives a subdivision but no country counts as without country. Takes no arguments.",
        read_policy(),
        move |_: CoverageArguments, invocation| {
            let get = services.coverage.clone();
            let budget = coverage_budget.clone();
            async move {
                let context = anonymous_context(&invocation);
                let result = execute(&budget, &invocation, get.execute(&context))
                    .await?
                    .map_err(errors::coverage)?;
                Ok(PublicListingSourceCoverageData::from(&result))
            }
        },
    )?;
    Ok(vec![search, detail, coverage])
}

async fn execute<T>(
    budget: &PublicListingSourceReadBudget,
    invocation: &InvocationContext,
    work: impl Future<Output = T>,
) -> Result<T, OperationError> {
    let _permit = budget.try_acquire().ok_or_else(|| {
        OperationError::Unavailable(static_error("public source reads are at capacity"))
    })?;
    invocation
        .execute(tokio::time::timeout(budget.request_timeout(), work))
        .await?
        .map_err(|source| OperationError::Unavailable(Box::new(source)))
}
