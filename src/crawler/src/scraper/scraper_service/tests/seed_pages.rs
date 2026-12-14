use super::*;
use crate::network::policy::NetworkErrorKind;
use crate::scraper::candidate_service::SchemaSeedCandidate;
use crate::scraper::scraper_service::{ScraperError, html_fetcher::FetchError};
use crate::spider::classification::listing_rows::{ListingRows, RowKey};

#[tokio::test]
async fn should_seed_schema_generation_with_additional_sample_pages_on_cache_miss() {
    let id = listing_source_id();
    let url = product_url();
    let primary_html = sample_html();

    let mut fetcher = MockHtmlFetcher::new();
    let primary_html_for_fetch = primary_html.clone();
    fetcher.expect_fetch().once().returning(move |_| {
        let html = primary_html_for_fetch.clone();
        Box::pin(async move { Ok(fetch_result(html)) })
    });

    let initial_schema = {
        let text_rule = |selector: &str| ExtractionRule {
            selector: CssSelector::from(selector),
            additional_selectors: vec![],
            extract: ExtractionKind::Text,
            cardinality: ExtractionCardinality::First,
        };
        let attr_rule_all = |selector: &str, attr: &str| ExtractionRule {
            selector: CssSelector::from(selector),
            additional_selectors: vec![],
            extract: ExtractionKind::Attribute { name: attr.into() },
            cardinality: ExtractionCardinality::All,
        };
        ProductCssSelectorSchema {
            source_listing_id: Some(text_rule("non-existent-id")),
            title: Some(text_rule("non-existent-title")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(text_rule("non-existent-state")),
            images: Some(attr_rule_all("img", "src")),
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        }
    };

    let schema = listing_source_product_schemas(id);
    let final_schema_for_generation = schema.product_schemas.first().cloned().unwrap();

    let mut schema_svc = MockProductListingSchemaService::new();
    let initial_schema_for_find = initial_schema.clone();
    schema_svc
        .expect_find_product_schema()
        .once()
        .returning(move |_| {
            let s = ListingSourceProductSchema {
                listing_source_id: listing_source_id(),
                product_schemas: vec![initial_schema_for_find.clone()],
                created: OffsetDateTime::now_utc(),
                updated: OffsetDateTime::now_utc(),
            };
            Box::pin(async move { Ok(Some(s)) })
        });
    schema_svc
        .expect_generate_single_schema_for_page()
        .once()
        .returning(move |_| {
            let s = final_schema_for_generation.clone();
            Box::pin(async move {
                Ok(generated_single_product(
                    s,
                    SchemaLlmEvaluationConfidence::High,
                ))
            })
        });
    let schema_for_persist = schema.clone();
    schema_svc
        .expect_save_product_schemas()
        .once()
        .returning(move |_, _| {
            let s = schema_for_persist.clone();
            Box::pin(async move { Ok(s) })
        });

    let mut cand_svc = MockScraperCandidateService::new();
    expect_budget_increment(&mut cand_svc, 1);
    expect_successful_bookkeeping(&mut cand_svc, id, url.clone(), CrawlerDisposition::Active);

    let service = ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(fetcher),
        Box::new(schema_svc),
        Arc::new(cand_svc),
        3,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    );

    let result = with_test_scrape_observation(service.scrape(normal_request(&id, &url)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.source_listing_id, "SKU-42");
}

#[tokio::test]
async fn should_fallback_to_primary_page_when_schema_seed_sampling_query_fails() {
    let id = listing_source_id();
    let url = product_url();

    let mut fetcher = MockHtmlFetcher::new();
    fetcher
        .expect_fetch()
        .once()
        .returning(|_| Box::pin(async { Ok(fetch_result(sample_html())) }));

    let schema = listing_source_product_schemas(id);
    let schema_for_create = schema.product_schemas.first().cloned().unwrap();
    let schema_for_save = schema.clone();
    let mut schema_svc = MockProductListingSchemaService::new();
    schema_svc
        .expect_find_product_schema()
        .once()
        .returning(|_| Box::pin(async { Ok(None) }));
    schema_svc
        .expect_create_product_schemas()
        .once()
        .withf(|html_pages| html_pages.len() == 1 && html_pages[0] == sample_html())
        .returning(move |_| {
            let s = vec![schema_for_create.clone()];
            Box::pin(async move { Ok(generated_schemas(s, SchemaLlmEvaluationConfidence::High)) })
        });
    schema_svc
        .expect_save_product_schemas()
        .once()
        .returning(move |_, _| {
            let s = schema_for_save.clone();
            Box::pin(async move { Ok(s) })
        });

    let mut cand_svc = MockScraperCandidateService::new();
    expect_budget_increment(&mut cand_svc, 1);
    cand_svc
        .expect_get_random_product_urls_for_schema_seed()
        .once()
        .returning(|_, _, _| Box::pin(async { Err(sqlx::Error::RowNotFound) }));
    expect_successful_bookkeeping(&mut cand_svc, id, url.clone(), CrawlerDisposition::Active);

    let service = ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(fetcher),
        Box::new(schema_svc),
        Arc::new(cand_svc),
        3,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    );

    let result = with_test_scrape_observation(service.scrape(normal_request(&id, &url)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.source_listing_id, "SKU-42");
}

#[tokio::test]
async fn should_propagate_circuit_failure_from_extra_schema_seed_fetch() {
    let id = listing_source_id();
    let url = product_url();
    let sample_seed_url = Url::parse("https://example.com/product/seed-fail").unwrap();
    let expected_primary_url = url.clone();

    let mut fetcher = MockHtmlFetcher::new();
    fetcher
        .expect_fetch()
        .times(2)
        .returning(move |requested_url| {
            let requested_url = requested_url.clone();
            let expected_primary_url = expected_primary_url.clone();
            Box::pin(async move {
                if requested_url == expected_primary_url {
                    Ok(fetch_result(sample_html()))
                } else {
                    Err(FetchError::Network {
                        kind: NetworkErrorKind::Timeout,
                        details: "timeout".to_string(),
                    })
                }
            })
        });
    fetcher.expect_domain_fetch_stats().returning(|_| None);

    let mut schema_svc = MockProductListingSchemaService::new();
    schema_svc
        .expect_find_product_schema()
        .once()
        .returning(|_| Box::pin(async { Ok(None) }));

    let mut cand_svc = MockScraperCandidateService::new();
    let sample_seed_url_clone = sample_seed_url.clone();
    cand_svc
        .expect_get_random_product_urls_for_schema_seed()
        .once()
        .returning(move |_, _, _| {
            let sampled = vec![SchemaSeedCandidate {
                url: sample_seed_url_clone.clone(),
                expected_last_captured_raw_input_sha256: None,
            }];
            Box::pin(async move { Ok(sampled) })
        });

    let service = ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(fetcher),
        Box::new(schema_svc),
        Arc::new(cand_svc),
        3,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    );

    let error = with_test_scrape_observation(service.scrape(normal_request(&id, &url)))
        .await
        .expect_err("a circuit-opening seed failure must propagate to the scheduler");
    assert!(matches!(
        error,
        ScraperError::HttpError {
            kind: NetworkErrorKind::Timeout,
            ..
        }
    ));
}

/// Asserts that a sampled seed page the shop answers with `seed_html` at `seed_final_url` is left
/// out of schema generation, which then sees the primary page alone.
async fn assert_seed_page_is_skipped(seed_html: String, seed_final_url: Url) {
    assert_seed_page_is_skipped_under(
        seed_html,
        seed_final_url,
        sample_html(),
        SeedCase::products(false),
    )
    .await;
}

/// The primary page, the sampled seed URL and the pattern a seed case scrapes under.
struct SeedCase {
    primary_url: Url,
    seed_url: Url,
    pattern: ProductUrlPattern,
}

impl SeedCase {
    /// A product page and a seed under a `/products/` pattern that requires product markup or
    /// does not.
    fn products(requires_product_markup: bool) -> Self {
        Self {
            primary_url: product_url(),
            seed_url: Url::parse("https://example.com/products/seed").unwrap(),
            pattern: ProductUrlPattern::parse("/products/")
                .unwrap()
                .requiring_product_markup(requires_product_markup)
                .unwrap(),
        }
    }
}

/// [`assert_seed_page_is_skipped`] for a primary page `primary_html` in `case`.
async fn assert_seed_page_is_skipped_under(
    seed_html: String,
    seed_final_url: Url,
    primary_html: String,
    case: SeedCase,
) {
    let id = listing_source_id();
    let url = case.primary_url;
    let sample_seed_url = case.seed_url;
    let primary_final_url = url.clone();
    let expected_primary_url = url.clone();
    let served_primary_html = primary_html.clone();

    let mut fetcher = MockHtmlFetcher::new();
    fetcher
        .expect_fetch()
        .times(2)
        .returning(move |requested_url| {
            let requested_url = requested_url.clone();
            let expected_primary_url = expected_primary_url.clone();
            let seed_final_url = seed_final_url.clone();
            let seed_html = seed_html.clone();
            let primary_html = served_primary_html.clone();
            let primary_final_url = primary_final_url.clone();
            Box::pin(async move {
                if requested_url == expected_primary_url {
                    Ok(fetch_result_for(primary_html, primary_final_url))
                } else {
                    Ok(fetch_result_for(seed_html, seed_final_url))
                }
            })
        });

    let schema = listing_source_product_schemas(id);
    let schema_for_create = schema.product_schemas.first().cloned().unwrap();
    let schema_for_save = schema.clone();
    let mut schema_svc = MockProductListingSchemaService::new();
    schema_svc
        .expect_find_product_schema()
        .once()
        .returning(|_| Box::pin(async { Ok(None) }));
    let expected_primary_html = primary_html.clone();
    schema_svc
        .expect_create_product_schemas()
        .once()
        .withf(move |html_pages| html_pages.len() == 1 && html_pages[0] == expected_primary_html)
        .returning(move |_| {
            let s = vec![schema_for_create.clone()];
            Box::pin(async move { Ok(generated_schemas(s, SchemaLlmEvaluationConfidence::High)) })
        });
    schema_svc
        .expect_save_product_schemas()
        .once()
        .returning(move |_, _| {
            let s = schema_for_save.clone();
            Box::pin(async move { Ok(s) })
        });

    let mut cand_svc = MockScraperCandidateService::new();
    expect_budget_increment(&mut cand_svc, 1);
    let sample_seed_url_clone = sample_seed_url.clone();
    cand_svc
        .expect_get_random_product_urls_for_schema_seed()
        .once()
        .returning(move |_, _, _| {
            let sampled = vec![SchemaSeedCandidate {
                url: sample_seed_url_clone.clone(),
                expected_last_captured_raw_input_sha256: None,
            }];
            Box::pin(async move { Ok(sampled) })
        });
    expect_successful_bookkeeping(&mut cand_svc, id, url.clone(), CrawlerDisposition::Active);

    let service = ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(fetcher),
        Box::new(schema_svc),
        Arc::new(cand_svc),
        3,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    );

    let request = ScrapeRequest {
        product_url_pattern: Some(case.pattern),
        ..normal_request_with_pattern(&id, &url, r"/products/")
    };
    let result = with_test_scrape_observation(service.scrape(request))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.source_listing_id, "SKU-42");
}

/// Under a pattern whose shared shape takes category pages too, a seed that describes no single
/// product would teach the first schema a category page.
#[tokio::test]
async fn should_skip_a_schema_seed_page_without_product_markup_under_a_markup_pattern() {
    let product_page = sample_html().replace(
        "<body>",
        r#"<body><script type="application/ld+json">{"@type":"Product","name":"Biedermeier Chair"}</script>"#,
    );
    assert_seed_page_is_skipped_under(
        sample_html(),
        Url::parse("https://example.com/products/seed").unwrap(),
        product_page,
        SeedCase::products(true),
    )
    .await;
}

/// Under a listing-row rule an item's listing page that moved to another listing page without
/// rows answers with that page, which would teach the first schema a category page.
#[tokio::test]
async fn should_skip_a_schema_seed_item_whose_listing_page_moved_to_another_listing_page() {
    let item = |page: &str, key: &str| {
        Url::parse(&format!("https://example.com/{page}/?aura-row={key}")).unwrap()
    };
    let pattern = ProductUrlPattern::parse("/(gemaelde|moebel)/")
        .and_then(|pattern| {
            pattern.with_listing_rows(Some(ListingRows {
                row: "div[id^=cc-m-product-]".to_owned(),
                key: RowKey::Attribute {
                    name: "id".to_owned(),
                },
            }))
        })
        .unwrap();
    assert_seed_page_is_skipped_under(
        "<html><body><h1>Möbel</h1><p>Derzeit keine Angebote.</p></body></html>".to_owned(),
        Url::parse("https://example.com/moebel/").unwrap(),
        sample_html(),
        SeedCase {
            primary_url: item("gemaelde", "cc-m-product-1"),
            seed_url: item("gemaelde", "cc-m-product-2"),
            pattern,
        },
    )
    .await;
}

#[tokio::test]
async fn should_skip_schema_seed_page_when_redirected_url_does_not_match_product_pattern() {
    assert_seed_page_is_skipped(
        sample_html(),
        Url::parse("https://example.com/collections/chairs").unwrap(),
    )
    .await;
}

/// A deleted product's empty answer is no template of the shop's product pages.
#[tokio::test]
async fn should_skip_schema_seed_page_that_is_an_empty_document() {
    assert_seed_page_is_skipped(
        "<script>alert('Not found');parent.location.href='/';</script>".to_owned(),
        Url::parse("https://example.com/products/seed").unwrap(),
    )
    .await;
}

#[tokio::test]
async fn should_not_query_seed_urls_when_schema_seed_pages_is_one() {
    let id = listing_source_id();
    let url = product_url();

    let mut fetcher = MockHtmlFetcher::new();
    fetcher
        .expect_fetch()
        .once()
        .returning(|_| Box::pin(async { Ok(fetch_result(sample_html())) }));

    let schema = listing_source_product_schemas(id);
    let schema_for_create = schema.product_schemas.first().cloned().unwrap();
    let schema_for_save = schema.clone();
    let mut schema_svc = MockProductListingSchemaService::new();
    schema_svc
        .expect_find_product_schema()
        .once()
        .returning(|_| Box::pin(async { Ok(None) }));
    schema_svc
        .expect_create_product_schemas()
        .once()
        .withf(|html_pages| html_pages.len() == 1 && html_pages[0] == sample_html())
        .returning(move |_| {
            let s = vec![schema_for_create.clone()];
            Box::pin(async move { Ok(generated_schemas(s, SchemaLlmEvaluationConfidence::High)) })
        });
    schema_svc
        .expect_save_product_schemas()
        .once()
        .returning(move |_, _| {
            let s = schema_for_save.clone();
            Box::pin(async move { Ok(s) })
        });

    let mut cand_svc = MockScraperCandidateService::new();
    expect_budget_increment(&mut cand_svc, 1);
    expect_successful_bookkeeping(&mut cand_svc, id, url.clone(), CrawlerDisposition::Active);

    let service = ScraperServiceImpl::new_with_schema_seed_pages(
        Box::new(fetcher),
        Box::new(schema_svc),
        Arc::new(cand_svc),
        3,
        DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
    );

    let result =
        with_test_scrape_observation(service.scrape(primary_only_request(&id, &url))).await;
    assert!(result.is_ok());
    assert!(result.unwrap().is_some());
}
