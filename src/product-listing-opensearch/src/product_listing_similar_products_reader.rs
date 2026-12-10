use crate::product_listing_document::ProductListingDocumentSerdeField;
use crate::product_listing_search_reader::map_search_response;
use crate::search_response_decoding::read_search_response;
use application::error::BoxError;
use opensearch::{OpenSearch, SearchParts};
use product_listing_core::product_listing_id::ProductListingId;
use product_listing_core::product_listing_search::ProductListingSearch;
use product_listing_service::ports::{
    CompiledProductListingSearch, ProductListingSimilarProductListingsReadError,
    ProductListingSimilarProductListingsReader, ProductListingSimilarProductListingsRequest,
};
use product_listing_service::use_cases::ProductListingSearchItem;

use serde_json::json;

const DEFAULT_INDEX: &str = "product-listings";

#[derive(Clone)]
pub struct OpenSearchProductListingSimilarProductListingsReader {
    client: OpenSearch,
    index: String,
}

impl OpenSearchProductListingSimilarProductListingsReader {
    pub fn new(client: OpenSearch) -> Self {
        Self {
            client,
            index: DEFAULT_INDEX.to_owned(),
        }
    }

    pub fn with_index(client: OpenSearch, index: impl Into<String>) -> Self {
        Self {
            client,
            index: index.into(),
        }
    }
}

#[async_trait::async_trait]
impl ProductListingSimilarProductListingsReader
    for OpenSearchProductListingSimilarProductListingsReader
{
    #[tracing::instrument(name = "opensearch_product_similar_products", skip_all)]
    async fn find_similar_product_listings(
        &self,
        request: &ProductListingSimilarProductListingsRequest,
    ) -> Result<Vec<ProductListingSearchItem>, ProductListingSimilarProductListingsReadError> {
        let response = self
            .client
            .search(SearchParts::Index(&[self.index.as_str()]))
            .body(build_similar_products_request(request))
            .send()
            .await
            .map_err(query_failed)?;
        let search_response = read_search_response(response, "similar product_listings")
            .await
            .map_err(|error| query_failed(error.into_source()))?;
        let search =
            ProductListingSearch::new(request.language, request.price_filter_plan.target_currency);
        let compiled_search =
            CompiledProductListingSearch::new(search, request.price_filter_plan.clone())
                .map_err(query_failed)?;

        map_search_response(&compiled_search, search_response)
            .map(|result| {
                without_source_listing(result.items, request, |item| item.product_listing_id)
            })
            .map_err(query_failed)
    }
}

fn query_failed(source: impl Into<BoxError>) -> ProductListingSimilarProductListingsReadError {
    ProductListingSimilarProductListingsReadError::SimilarProductListingsQueryFailed {
        source: source.into(),
    }
}

/// A plain, unfiltered kNN query: a filtered kNN is several times slower and is what pushes
/// the query past the search timeout while the index is degraded. Tombstones carry no
/// `embedding`, so kNN never scores them. The source listing is its own nearest neighbour, so
/// the query asks for one more candidate and [`without_source_listing`] drops it afterwards.
pub(crate) fn build_similar_products_request(
    request: &ProductListingSimilarProductListingsRequest,
) -> serde_json::Value {
    let candidates = request.limit.get() + 1;
    json!({
        "_source": { "excludes": [ProductListingDocumentSerdeField::Embedding] },
        "size": candidates,
        "query": {
            "knn": {
                ProductListingDocumentSerdeField::Embedding.as_str(): {
                    "vector": request.embedding,
                    "k": candidates,
                }
            }
        }
    })
}

/// Removes the source listing from the kNN candidates, keeping their order, and truncates them
/// to the requested limit.
fn without_source_listing<T>(
    candidates: Vec<T>,
    request: &ProductListingSimilarProductListingsRequest,
    product_listing_id: impl Fn(&T) -> ProductListingId,
) -> Vec<T> {
    let limit = usize::try_from(request.limit.get()).unwrap_or(usize::MAX);
    candidates
        .into_iter()
        .filter(|candidate| product_listing_id(candidate) != request.product_listing_id)
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fxrate_core::{FX_RATE_SCALE, FxRateId, FxRateQuote, FxRateSource, NewFxRateSnapshot};
    use localization::Language;
    use money::Currency;
    use opensearch::http::transport::{SingleNodeConnectionPool, TransportBuilder};
    use product_listing_service::ports::{
        ProductListingPriceFilterPlan, SimilarProductListingsLimit,
    };
    use serde_json::json;
    use strum::IntoEnumIterator;
    use time::OffsetDateTime;
    use url::Url;

    fn test_price_filter_plan() -> ProductListingPriceFilterPlan {
        let snapshot = NewFxRateSnapshot::capture_eur(
            FxRateId::new(),
            OffsetDateTime::UNIX_EPOCH,
            FxRateSource::FxRatesApi,
            Currency::Eur,
            Currency::iter().map(|currency| FxRateQuote::new(currency, FX_RATE_SCALE)),
        )
        .and_then(|snapshot| Ok(snapshot.into_persisted(1_i64.try_into()?)))
        .unwrap_or_else(|error| panic!("test FX snapshot must be valid: {error}"));
        ProductListingPriceFilterPlan::compile(snapshot, Currency::Eur, None)
            .unwrap_or_else(|error| panic!("test plan must compile: {error}"))
    }

    fn request(
        product_listing_id: ProductListingId,
        limit: SimilarProductListingsLimit,
    ) -> ProductListingSimilarProductListingsRequest {
        ProductListingSimilarProductListingsRequest {
            product_listing_id,
            embedding: vec![0.1, 0.2],
            language: Language::De,
            price_filter_plan: test_price_filter_plan(),
            limit,
        }
    }

    #[test]
    fn should_build_plain_knn_request_without_filter_or_embedding_source() {
        let request = request(
            ProductListingId::new(),
            SimilarProductListingsLimit::default(),
        );

        let actual = build_similar_products_request(&request);

        assert_eq!(
            json!({
                "_source": { "excludes": ["embedding"] },
                "size": 21,
                "query": { "knn": { "embedding": { "vector": request.embedding, "k": 21 } } }
            }),
            actual
        );
    }

    #[test]
    fn should_ask_for_one_candidate_more_than_the_requested_limit() {
        for limit in [
            SimilarProductListingsLimit::MIN,
            20,
            SimilarProductListingsLimit::MAX,
        ] {
            let request = request(
                ProductListingId::new(),
                SimilarProductListingsLimit::clamped(limit),
            );

            let actual = build_similar_products_request(&request);

            assert_eq!(actual.pointer("/size"), Some(&json!(limit + 1)));
            assert_eq!(
                actual.pointer("/query/knn/embedding/k"),
                Some(&json!(limit + 1))
            );
        }
    }

    #[test]
    fn should_drop_the_source_listing_and_keep_the_neighbour_order() {
        let source = ProductListingId::new();
        let neighbours: Vec<_> = std::iter::repeat_with(ProductListingId::new)
            .take(2)
            .collect();
        let request = request(source, SimilarProductListingsLimit::clamped(2));

        let actual =
            without_source_listing(vec![neighbours[0], source, neighbours[1]], &request, |id| {
                *id
            });

        assert_eq!(neighbours, actual);
    }

    #[test]
    fn should_truncate_to_the_limit_when_the_source_listing_is_not_a_candidate() {
        let candidates: Vec<_> = std::iter::repeat_with(ProductListingId::new)
            .take(3)
            .collect();
        let request = request(
            ProductListingId::new(),
            SimilarProductListingsLimit::clamped(2),
        );

        let actual = without_source_listing(candidates.clone(), &request, |id| *id);

        assert_eq!(candidates[..2], actual[..]);
    }

    #[tokio::test]
    async fn should_preserve_transport_failure_when_similar_search_cannot_connect()
    -> Result<(), Box<dyn std::error::Error>> {
        let pool = SingleNodeConnectionPool::new(Url::parse("http://127.0.0.1:1")?);
        let reader = OpenSearchProductListingSimilarProductListingsReader::new(OpenSearch::new(
            TransportBuilder::new(pool).disable_proxy().build()?,
        ));
        let request = request(
            ProductListingId::new(),
            SimilarProductListingsLimit::default(),
        );

        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            reader.find_similar_product_listings(&request),
        )
        .await?;

        let Err(ProductListingSimilarProductListingsReadError::SimilarProductListingsQueryFailed {
            source,
        }) = result
        else {
            panic!("an unreachable search engine must fail the similar products query");
        };
        assert!(source.downcast_ref::<opensearch::Error>().is_some());
        Ok(())
    }
}
