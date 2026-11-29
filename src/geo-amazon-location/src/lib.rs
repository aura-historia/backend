//! Amazon Location Places v2 adapter: Geocode and GetPlace for durable resolution, and
//! Autocomplete for address suggestions. Credentials/SDK clients are injected.
mod config;
mod mapping;
mod regions;
mod suggestions;

pub use config::{
    AmazonLocationConfig, ENDPOINT, InvalidAmazonLocationConfig, REGION, TERMS_PROFILE,
};
pub use suggestions::AmazonLocationAddressSuggester;

use application::error::{box_error, static_error};
use aws_sdk_geoplaces::{
    Client,
    error::{ProvideErrorMetadata, SdkError},
    operation::{
        geocode::builders::GeocodeFluentBuilder,
        get_place::{GetPlaceError, GetPlaceOutput},
    },
    types::{GeocodeFilter, GeocodeIntendedUse, GetPlaceIntendedUse},
};
use geo::CountryCode;
use geo_service::geocoding::{
    GeocodingError, GeocodingFailure, GeocodingProvider, GeocodingRequest, GeocodingResult,
    PlaceLookup, PlaceReference, ResultRetention,
};

pub struct AmazonLocationGeocoder {
    client: Client,
    config: AmazonLocationConfig,
    in_flight: tokio::sync::Semaphore,
}

const MAX_IN_FLIGHT: usize = 8;

impl AmazonLocationGeocoder {
    pub fn new(
        client: Client,
        config: AmazonLocationConfig,
    ) -> Result<Self, InvalidAmazonLocationConfig> {
        if client.config().region().map(|r| r.as_ref()) != Some(REGION) {
            return Err(InvalidAmazonLocationConfig::RegionOrEndpoint);
        }
        // Pin the reviewed endpoint and default resolver, overriding inherited endpoint
        // settings. A region/provider change needs a separate terms/quality review.
        Ok(Self {
            client: config.bounded_client(&client),
            config,
            in_flight: tokio::sync::Semaphore::new(MAX_IN_FLIGHT),
        })
    }

    fn request(&self, request: &GeocodingRequest) -> GeocodeFluentBuilder {
        let mut builder = self
            .client
            .geocode()
            .query_text(request.query().as_str())
            .max_results(request.candidate_limit() as i32)
            .intended_use(match self.config.retention {
                ResultRetention::Storage => GeocodeIntendedUse::Storage,
                ResultRetention::SingleUse => GeocodeIntendedUse::SingleUse,
            });
        if let Some(constraint) = request.constraint() {
            builder = builder.filter(
                GeocodeFilter::builder()
                    .include_countries(constraint.associated_country().alpha2())
                    .build(),
            );
        }
        if let Some(point) = request.bias_position() {
            // AWS uses [longitude, latitude]; domain accessors explicitly name the other order.
            builder = builder.set_bias_position(Some(vec![
                point.longitude_degrees(),
                point.latitude_degrees(),
            ]));
        }
        if let Some(language) = request.language() {
            builder = builder.language(language.as_str());
        }
        // No submitted assertions are appended to or rewritten into QueryText. A caller
        // explicitly chooses hard constraints or a ranking hint independently of assertions.
        builder
    }
}

impl AmazonLocationGeocoder {
    /// HERE forbids retaining Japanese data, so a retained request constrained to Japan fails
    /// before any paid call.
    fn refuse_unretainable(&self, request: &GeocodingRequest) -> Result<(), GeocodingError> {
        if self.config.retention.permits_storage()
            && request
                .constraint()
                .is_some_and(|constraint| constraint.associated_country() == CountryCode::JPN)
        {
            return Err(GeocodingError {
                kind: GeocodingFailure::StorageNotPermitted,
                source: static_error("Places v2 results for Japan cannot be retained"),
            });
        }
        Ok(())
    }

    /// Bounds one provider call, including credential resolution, SDK backoff and response
    /// parsing: the SDK timeout alone need not bound time spent resolving credentials outside
    /// operation execution.
    async fn bounded<T>(
        &self,
        call: impl std::future::Future<Output = Result<T, GeocodingError>>,
    ) -> Result<T, GeocodingError> {
        tokio::time::timeout(self.config.deadline, async {
            let _permit = self
                .in_flight
                .acquire()
                .await
                .map_err(|source| GeocodingError {
                    kind: GeocodingFailure::Configuration,
                    source: box_error(source),
                })?;
            call.await
        })
        .await
        .map_err(|source| GeocodingError {
            kind: GeocodingFailure::Timeout,
            source: box_error(source),
        })?
    }
}

#[async_trait::async_trait]
impl GeocodingProvider for AmazonLocationGeocoder {
    async fn geocode(&self, request: &GeocodingRequest) -> Result<GeocodingResult, GeocodingError> {
        if request.query().as_str().chars().count() > 200 {
            return Err(GeocodingError {
                kind: GeocodingFailure::UnsupportedInput,
                source: static_error(
                    "Places v2 query text exceeds the provider's 200-character limit",
                ),
            });
        }
        self.refuse_unretainable(request)?;
        let response = self
            .bounded(async { self.request(request).send().await.map_err(map_sdk_error) })
            .await?;
        mapping::map_response(response, request, self.config.retention)
    }

    async fn look_up_place(
        &self,
        place: &PlaceReference,
        request: &GeocodingRequest,
    ) -> Result<PlaceLookup, GeocodingError> {
        self.refuse_unretainable(request)?;
        let mut builder = self
            .client
            .get_place()
            .place_id(place.as_str())
            .intended_use(match self.config.retention {
                ResultRetention::Storage => GetPlaceIntendedUse::Storage,
                ResultRetention::SingleUse => GetPlaceIntendedUse::SingleUse,
            });
        if let Some(language) = request.language() {
            builder = builder.language(language.as_str());
        }
        let response = self
            .bounded(async {
                match builder.send().await {
                    Ok(output) => Ok(Some(output)),
                    Err(error) if is_unknown_place(&error) => Ok(None),
                    Err(error) => Err(map_sdk_error(error)),
                }
            })
            .await?;
        response.map_or(Ok(PlaceLookup::Unknown), |output: GetPlaceOutput| {
            mapping::map_place_response(&output, request, self.config.retention)
                .map(PlaceLookup::Found)
        })
    }
}

/// GetPlace answers a reference it does not know, including a malformed or stale one, with a
/// validation error or not found. That is a lookup outcome, not a configuration failure.
fn is_unknown_place(error: &SdkError<GetPlaceError>) -> bool {
    match error {
        SdkError::ServiceError(error) => {
            matches!(error.raw().status().as_u16(), 400 | 404)
                && matches!(
                    error.err().code(),
                    Some("ValidationException" | "ResourceNotFoundException")
                )
        }
        _ => false,
    }
}

// Not `platform_aws::AwsSdkFailure`: this class is persisted and decides whether a resolution is
// blocked or retried, so it must not move when the shared vocabulary grows for other services.
fn map_sdk_error<E>(source: SdkError<E>) -> GeocodingError
where
    E: ProvideErrorMetadata + std::error::Error + Send + Sync + 'static,
{
    let kind = match &source {
        SdkError::TimeoutError(_) => GeocodingFailure::Timeout,
        SdkError::DispatchFailure(error) if error.is_timeout() => GeocodingFailure::Timeout,
        SdkError::DispatchFailure(error) if error.is_io() => GeocodingFailure::Unavailable,
        SdkError::ConstructionFailure(_) | SdkError::DispatchFailure(_) => {
            GeocodingFailure::Configuration
        }
        SdkError::ServiceError(error) => {
            let status = error.raw().status().as_u16();
            match (status, error.err().code()) {
                (200..=299, _) => GeocodingFailure::InvalidResponse,
                (429, _) | (_, Some("ThrottlingException")) => GeocodingFailure::Throttled,
                (401 | 403, _)
                | (
                    _,
                    Some(
                        "AccessDeniedException"
                        | "UnrecognizedClientException"
                        | "InvalidSignatureException"
                        | "ExpiredTokenException",
                    ),
                ) => GeocodingFailure::Authentication,
                (408 | 504, _) => GeocodingFailure::Timeout,
                (500..=599, _) => GeocodingFailure::Unavailable,
                _ => GeocodingFailure::Configuration,
            }
        }
        SdkError::ResponseError(error) => match error.raw().status().as_u16() {
            401 | 403 => GeocodingFailure::Authentication,
            408 | 504 => GeocodingFailure::Timeout,
            429 => GeocodingFailure::Throttled,
            500..=599 => GeocodingFailure::Unavailable,
            400..=499 => GeocodingFailure::Configuration,
            _ => GeocodingFailure::InvalidResponse,
        },
        _ => GeocodingFailure::Unavailable,
    };
    // The original SDK error (including retry exhaustion) remains in the source chain.
    // Do not log its Display/Debug, raw response, or arbitrary provider message/code.
    GeocodingError {
        kind,
        source: box_error(source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_sdk_geoplaces::operation::geocode::GeocodeError;
    use aws_sdk_geoplaces::{
        config::{Credentials, Region, retry::RetryConfig},
        operation::geocode::GeocodeOutput,
        types::{GeocodeResultItem, MatchScoreDetails, PlaceType},
    };
    use geo::{
        AddressText, CountryCode, DerivedGeography, GeoPoint, GeographicDescription,
        SpatialPrecision, SubdivisionCode, SubmittedGeography,
    };
    use geo_service::geocoding::{
        CandidateIssue, CandidateUsability, GeocodingOutcome, GeographicConstraint,
    };
    use serde::Deserialize;
    use serde_json::{Value, json};
    use std::{error::Error, time::Duration};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    fn request() -> GeocodingRequest {
        GeocodingRequest::new(AddressText::new("  Vancouver\r\nBritish Columbia  ").unwrap())
    }

    fn sdk_client(endpoint: &str) -> Client {
        Client::from_conf(
            aws_sdk_geoplaces::Config::builder()
                .behavior_version_latest()
                .region(Region::new(REGION))
                .credentials_provider(Credentials::new(
                    "test",
                    "test",
                    None,
                    None,
                    "offline-fixture",
                ))
                .endpoint_url(endpoint)
                .build(),
        )
    }

    // The public constructor pins AWS egress. Test-only composition replaces that endpoint
    // with an isolated local fixture server after applying the actual timeout/retry settings.
    fn provider(server: &MockServer, config: AmazonLocationConfig) -> AmazonLocationGeocoder {
        let bounded = config.bounded_client(&sdk_client(&server.uri()));
        let client = Client::from_conf(
            bounded
                .config()
                .to_builder()
                .endpoint_url(server.uri())
                .retry_config(
                    RetryConfig::standard()
                        .with_max_attempts(config.max_attempts)
                        .with_initial_backoff(Duration::from_millis(1)),
                )
                .build(),
        );
        AmazonLocationGeocoder {
            client,
            config,
            in_flight: tokio::sync::Semaphore::new(MAX_IN_FLIGHT),
        }
    }

    fn success(body: Value, bucket: &str) -> ResponseTemplate {
        ResponseTemplate::new(200)
            .insert_header("x-amz-geo-pricing-bucket", bucket)
            .set_body_json(body)
    }

    fn canada() -> Value {
        json!({"ResultItems": [{"PlaceId": "synthetic-ca", "PlaceType": "Locality",
        "Title": "Vancouver", "Position": [-123.12, 49.28],
        "Address": {"Country": {"Code2": "CA", "Code3": "CAN"},
            "Region": {"Code": "BC", "Name": "British Columbia"}}}]})
    }

    async fn mount(server: &MockServer, response: ResponseTemplate, count: u64) {
        Mock::given(method("POST"))
            .and(path("/v2/geocode"))
            .respond_with(response)
            .expect(count)
            .mount(server)
            .await;
    }

    fn candidates(result: &GeocodingResult) -> &[geo_service::geocoding::GeocodingCandidate] {
        match &result.outcome {
            GeocodingOutcome::Candidates(candidates) => candidates.as_slice(),
            GeocodingOutcome::NoMatch => panic!("expected fixture candidates"),
        }
    }

    #[derive(Deserialize)]
    struct Fixture {
        name: String,
        query: String,
        response: Value,
        countries: Vec<Option<String>>,
        precisions: Vec<Option<String>>,
        subdivisions: Vec<Option<String>>,
        issues: Vec<String>,
    }

    #[tokio::test]
    async fn postal_evidence_regression_reaches_private_acceptance_through_the_real_adapter() {
        use geo_service::resolution::{
            ResolutionInput, ResolutionScope, ResolutionStatus, RetentionPurpose, ScopeKind,
            evaluate,
        };
        let server = MockServer::start().await;
        let provider = provider(
            &server,
            AmazonLocationConfig::default().with_retention(ResultRetention::Storage),
        );
        let request = GeocodingRequest::new(AddressText::new("Synthetic London address").unwrap())
            .with_submitted(SubmittedGeography::new(
                GeographicDescription::new(
                    None,
                    Some(CountryCode::GBR),
                    None,
                    Some(geo::PostalCode::new("SW1A 1AA").unwrap()),
                )
                .unwrap()
                .unwrap(),
            ));
        let input = ResolutionInput::new(
            request.clone(),
            ResolutionScope::new(
                ScopeKind::User,
                Some("01900000-0000-7000-8000-000000000008".parse().unwrap()),
            )
            .unwrap(),
            RetentionPurpose::UserLocation,
        )
        .unwrap();
        for (postal, expected) in [
            (Some("sw1a1aa"), ResolutionStatus::Accepted),
            (Some("SW1A 2AA"), ResolutionStatus::Ambiguous),
            (None, ResolutionStatus::Ambiguous),
        ] {
            server.reset().await;
            let body = json!({"ResultItems": [{"PlaceId": "synthetic-gb", "PlaceType": "PointAddress",
            "Position": [-0.1, 51.5], "Address": {"Country": {"Code2": "GB"}, "PostalCode": postal}}]});
            mount(&server, success(body, "Stored"), 1).await;
            let result = provider.geocode(&request).await.unwrap();
            assert_eq!(
                postal,
                candidates(&result)[0]
                    .geography()
                    .unwrap()
                    .description()
                    .unwrap()
                    .postal_code()
                    .map(|p| p.as_str())
            );
            let evidence = evaluate(&input, result, TERMS_PROFILE).unwrap();
            assert_eq!(expected, evidence.status);
            assert_eq!(
                expected == ResolutionStatus::Accepted,
                evidence.accepted_index.is_some()
            );
        }
        for postal in [String::new(), "x".repeat(65), "invalid\npostal".into()] {
            server.reset().await;
            let body = json!({"ResultItems": [{"PlaceId": "synthetic-gb", "PlaceType": "PointAddress",
            "Position": [-0.1, 51.5], "Address": {"Country": {"Code2": "GB"}, "PostalCode": postal}}]});
            mount(&server, success(body, "Stored"), 1).await;
            assert_eq!(
                GeocodingFailure::InvalidResponse,
                provider.geocode(&request).await.unwrap_err().kind
            );
        }
    }

    #[tokio::test]
    async fn representative_offline_fixtures_use_real_sdk_encoding_and_parsing() {
        let fixtures: Vec<Fixture> =
            serde_json::from_str(include_str!("../fixtures/geocode.json")).unwrap();
        let server = MockServer::start().await;
        let provider = provider(&server, AmazonLocationConfig::default());
        for fixture in fixtures {
            server.reset().await;
            mount(&server, success(fixture.response.clone(), "Core"), 1).await;
            let request = GeocodingRequest::new(AddressText::new(fixture.query.clone()).unwrap());
            let result = provider.geocode(&request).await.unwrap();
            if fixture.countries.is_empty() {
                assert!(
                    matches!(result.outcome, GeocodingOutcome::NoMatch),
                    "{}",
                    fixture.name
                );
            } else {
                let candidates = candidates(&result);
                assert_eq!(
                    fixture.countries.len(),
                    candidates.len(),
                    "{}",
                    fixture.name
                );
                for (index, candidate) in candidates.iter().enumerate() {
                    let geography = candidate.geography().unwrap();
                    let description = geography.description();
                    assert_eq!(
                        fixture.countries[index].as_deref(),
                        description
                            .and_then(GeographicDescription::country)
                            .map(|country| country.alpha2()),
                        "{}",
                        fixture.name
                    );
                    assert_eq!(
                        fixture.subdivisions[index].as_deref(),
                        description
                            .and_then(GeographicDescription::subdivision)
                            .map(SubdivisionCode::as_str),
                        "{}",
                        fixture.name
                    );
                    assert_eq!(
                        fixture.precisions[index].as_deref(),
                        geography.position().map(|p| p.precision().as_str()),
                        "{}",
                        fixture.name
                    );
                    if let Some(position) = geography.position() {
                        let coordinates = &fixture.response["ResultItems"][index]["Position"];
                        assert_eq!(
                            coordinates[0].as_f64().unwrap(),
                            position.point().longitude_degrees()
                        );
                        assert_eq!(
                            coordinates[1].as_f64().unwrap(),
                            position.point().latitude_degrees()
                        );
                        assert_eq!(None, position.accuracy_metres());
                    }
                    assert_eq!(
                        fixture.issues,
                        candidate
                            .issues()
                            .iter()
                            .map(|issue| format!("{issue:?}"))
                            .collect::<Vec<_>>(),
                        "{}",
                        fixture.name
                    );
                    assert_eq!(CandidateUsability::Usable, candidate.usability());
                    assert_eq!("AMAZON_LOCATION", candidate.provenance().provider);
                    assert_eq!(REGION, candidate.provenance().region);
                    assert_eq!(TERMS_PROFILE, candidate.provenance().interpretation_profile);
                }
                if let GeocodingOutcome::Candidates(set) = &result.outcome {
                    assert_eq!(fixture.countries.len() > 1, set.has_multiple_candidates());
                }
            }
            let received = server.received_requests().await.unwrap();
            let body: Value = serde_json::from_slice(&received[0].body).unwrap();
            assert_eq!(fixture.query, body["QueryText"].as_str().unwrap());
            assert_eq!("SingleUse", body["IntendedUse"]);
            assert_eq!(5, body["MaxResults"]);
            assert!(body.get("Filter").is_none());
            assert!(body.get("AdditionalFeatures").is_none());
            assert_eq!(fixture.query, request.query().as_str());
            assert!(!result.retention.permits_storage());
        }
    }

    #[tokio::test]
    async fn assertions_constraints_hints_and_language_have_distinct_semantics() {
        let server = MockServer::start().await;
        mount(&server, success(canada(), "Core"), 1).await;
        let submitted = SubmittedGeography::new(
            GeographicDescription::new(
                Some(AddressText::new("submitted observation").unwrap()),
                Some(CountryCode::DEU),
                Some(SubdivisionCode::new("DE-BE").unwrap()),
                None,
            )
            .unwrap()
            .unwrap(),
        );
        let request = request()
            .with_submitted(submitted.clone())
            .with_constraint(GeographicConstraint::new(Some(CountryCode::USA), None).unwrap())
            .with_bias_position(GeoPoint::new(52.52, 13.405).unwrap())
            .with_language(localization::Language::Fr);
        let result = provider(&server, AmazonLocationConfig::default())
            .geocode(&request)
            .await
            .unwrap();
        let candidate = &candidates(&result)[0];
        assert_eq!(
            CandidateUsability::ConstraintMismatch,
            candidate.usability()
        );
        assert!(
            candidate
                .issues()
                .contains(&CandidateIssue::CountryConstraintMismatch)
        );
        assert!(
            candidate
                .issues()
                .contains(&CandidateIssue::SubmittedCountryMismatch)
        );
        assert!(
            candidate
                .issues()
                .contains(&CandidateIssue::SubmittedSubdivisionMismatch)
        );
        assert_eq!(Some(&submitted), request.submitted());
        let body: Value =
            serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
        assert_eq!(request.query().as_str(), body["QueryText"]);
        assert_eq!(json!({"IncludeCountries": ["US"]}), body["Filter"]);
        assert_eq!(json!([13.405, 52.52]), body["BiasPosition"]);
        assert_eq!("fr", body["Language"]);
        assert_eq!(
            Some(CountryCode::CAN),
            candidate
                .geography()
                .unwrap()
                .description()
                .unwrap()
                .country()
        );
    }

    #[tokio::test]
    async fn unsupported_subdivision_cannot_verify_a_hard_constraint() {
        let server = MockServer::start().await;
        let mut response = canada();
        response["ResultItems"][0]["Address"]["Region"]["Code"] = json!("ZZ");
        mount(&server, success(response, "Core"), 1).await;
        let request = request().with_constraint(
            GeographicConstraint::new(None, Some(SubdivisionCode::new("CA-ON").unwrap())).unwrap(),
        );
        let result = provider(&server, AmazonLocationConfig::default())
            .geocode(&request)
            .await
            .unwrap();
        assert_eq!(
            CandidateUsability::UnverifiedConstraint,
            candidates(&result)[0].usability()
        );
        assert!(
            candidates(&result)[0]
                .issues()
                .contains(&CandidateIssue::UnsupportedSubdivision)
        );
    }

    #[tokio::test]
    async fn country_and_subdivision_mismatches_are_not_absence_or_outages() {
        let server = MockServer::start().await;
        mount(&server, success(canada(), "Core"), 2).await;
        let provider = provider(&server, AmazonLocationConfig::default());
        let constrained = request().with_constraint(
            GeographicConstraint::new(None, Some(SubdivisionCode::new("CA-ON").unwrap())).unwrap(),
        );
        let result = provider.geocode(&constrained).await.unwrap();
        assert_eq!(
            CandidateUsability::ConstraintMismatch,
            candidates(&result)[0].usability()
        );
        assert!(
            candidates(&result)[0]
                .issues()
                .contains(&CandidateIssue::SubdivisionConstraintMismatch)
        );
        let asserted = request().with_submitted(SubmittedGeography::new(
            GeographicDescription::new(None, Some(CountryCode::DEU), None, None)
                .unwrap()
                .unwrap(),
        ));
        let result = provider.geocode(&asserted).await.unwrap();
        assert_eq!(
            CandidateUsability::AssertionMismatch,
            candidates(&result)[0].usability()
        );
    }

    #[tokio::test]
    async fn contradictory_country_fields_do_not_form_coherent_geography() {
        let server = MockServer::start().await;
        let mut response = canada();
        response["ResultItems"][0]["Address"]["Country"]["Code3"] = json!("USA");
        mount(&server, success(response, "Core"), 1).await;
        let result = provider(&server, AmazonLocationConfig::default())
            .geocode(&request())
            .await
            .unwrap();
        let candidate = &candidates(&result)[0];
        assert_eq!(None, candidate.geography());
        assert_eq!(CandidateUsability::Inconsistent, candidate.usability());
    }

    #[tokio::test]
    async fn malformed_successes_invalid_coordinates_and_excess_candidates_fail_closed() {
        let server = MockServer::start().await;
        let provider = provider(&server, AmazonLocationConfig::default());
        let mut responses = vec![json!({}), json!({"ResultItems": [{}]})];
        // Tokyo swapped lat/lon is outside latitude bounds; both-in-range swaps are checked
        // separately against exact expected fixture coordinates, not guessed heuristically.
        for position in [
            json!([35.681, 139.767]),
            json!([0, 91]),
            json!([181, 0]),
            json!([0]),
            json!([0, 0, 0]),
            json!([null, 0]),
            json!(["NaN", 0]),
            json!([0, "Infinity"]),
        ] {
            let mut response = canada();
            response["ResultItems"][0]["Position"] = position;
            responses.push(response);
        }
        let mut over_limit = canada();
        over_limit["ResultItems"] = json!(vec![canada()["ResultItems"][0].clone(); 6]);
        responses.push(over_limit);
        for response in responses {
            server.reset().await;
            mount(&server, success(response, "Core"), 1).await;
            let error = provider.geocode(&request()).await.unwrap_err();
            assert_eq!(GeocodingFailure::InvalidResponse, error.kind);
            assert!(error.source().is_some());
        }
        server.reset().await;
        mount(
            &server,
            ResponseTemplate::new(200)
                .insert_header("x-amz-geo-pricing-bucket", "Core")
                .set_body_raw("{malformed-json", "application/json"),
            1,
        )
        .await;
        let error = provider.geocode(&request()).await.unwrap_err();
        assert_eq!(GeocodingFailure::InvalidResponse, error.kind);
        assert!(
            error
                .source()
                .unwrap()
                .downcast_ref::<SdkError<GeocodeError>>()
                .is_some()
        );
        // Nonfinite f64 values can also come from SDK/custom decoding paths, independently
        // of JSON's numeric grammar. Test the adapter-to-domain boundary directly.
        for coordinate in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let item = GeocodeResultItem::builder()
                .place_id("synthetic-nonfinite")
                .place_type(PlaceType::PointAddress)
                .title("synthetic")
                .set_position(Some(vec![coordinate, 0.0]))
                .build()
                .unwrap();
            let response = GeocodeOutput::builder()
                .pricing_bucket("Core")
                .result_items(item)
                .build()
                .unwrap();
            assert_eq!(
                GeocodingFailure::InvalidResponse,
                mapping::map_response(response, &request(), ResultRetention::SingleUse)
                    .unwrap_err()
                    .kind
            );
        }
    }

    #[test]
    fn invalid_scores_are_not_calibrated_probabilities_or_silent_absence() {
        for score in [f64::NAN, f64::INFINITY, -0.1, 1.1] {
            let item = GeocodeResultItem::builder()
                .place_id("synthetic-score")
                .place_type(PlaceType::Country)
                .title("synthetic")
                .match_scores(MatchScoreDetails::builder().overall(score).build())
                .build()
                .unwrap();
            let response = GeocodeOutput::builder()
                .pricing_bucket("Core")
                .result_items(item)
                .build()
                .unwrap();
            assert_eq!(
                GeocodingFailure::InvalidResponse,
                mapping::map_response(response, &request(), ResultRetention::SingleUse)
                    .unwrap_err()
                    .kind
            );
        }
    }

    #[tokio::test]
    async fn sdk_defaulted_match_scores_do_not_invent_provider_evidence() {
        let server = MockServer::start().await;
        let provider = provider(&server, AmazonLocationConfig::default());
        for (scores, expected) in [
            (json!({}), None),
            (json!({"Components": {"Address": {"Country": 1.0}}}), None),
            (json!({"Overall": null}), None),
            (json!({"Overall": 0.0}), None),
            (json!({"Overall": 0.8}), Some(0.8)),
        ] {
            server.reset().await;
            let mut response = canada();
            response["ResultItems"][0]["MatchScores"] = scores;
            mount(&server, success(response, "Core"), 1).await;
            let result = provider.geocode(&request()).await.unwrap();
            assert_eq!(expected, candidates(&result)[0].score().map(|s| s.value()));
        }
    }

    #[tokio::test]
    async fn adapter_configuration_encodes_retention_for_address_only_requests() {
        let server = MockServer::start().await;
        for (retention, intended_use, bucket) in [
            (ResultRetention::SingleUse, "SingleUse", "Core"),
            (ResultRetention::Storage, "Storage", "Stored"),
        ] {
            server.reset().await;
            mount(&server, success(canada(), bucket), 1).await;
            let provider = provider(
                &server,
                AmazonLocationConfig::default().with_retention(retention),
            );
            let request = request();
            let result = provider.geocode(&request).await.unwrap();
            assert_eq!(retention, result.retention);
            assert_eq!(
                retention == ResultRetention::Storage,
                result.retention.permits_storage()
            );
            let body: Value =
                serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
            assert_eq!(request.query().as_str(), body["QueryText"]);
            assert_eq!(intended_use, body["IntendedUse"]);
            assert!(body.get("Filter").is_none());
        }
    }

    #[tokio::test]
    async fn storage_rejects_japan_constraints_and_results_without_a_retainable_candidate() {
        let server = MockServer::start().await;
        let provider = provider(
            &server,
            AmazonLocationConfig::default().with_retention(ResultRetention::Storage),
        );
        let japan = request()
            .with_constraint(GeographicConstraint::new(Some(CountryCode::JPN), None).unwrap());
        assert_eq!(
            GeocodingFailure::StorageNotPermitted,
            provider.geocode(&japan).await.unwrap_err().kind
        );
        assert!(server.received_requests().await.unwrap().is_empty());
        let request = request()
            .with_constraint(GeographicConstraint::new(Some(CountryCode::CAN), None).unwrap());
        for country in [
            json!({"Code2": "JP", "Code3": "JPN"}),
            json!({"Code2": "CA", "Code3": "USA"}),
            json!({"Code2": "XX"}),
            json!({"Code2": "ca", "Code3": "CAN"}),
            json!({}),
        ] {
            server.reset().await;
            let mut response = canada();
            response["ResultItems"][0]["Address"]["Country"] = country;
            mount(&server, success(response, "Stored"), 1).await;
            assert_eq!(
                GeocodingFailure::StorageNotPermitted,
                provider.geocode(&request).await.unwrap_err().kind
            );
        }
    }

    #[tokio::test]
    async fn storage_permission_does_not_accept_a_country_constraint_mismatch() {
        let server = MockServer::start().await;
        mount(&server, success(canada(), "Stored"), 1).await;
        let provider = provider(
            &server,
            AmazonLocationConfig::default().with_retention(ResultRetention::Storage),
        );
        let request = request()
            .with_constraint(GeographicConstraint::new(Some(CountryCode::USA), None).unwrap());
        let result = provider.geocode(&request).await.unwrap();
        assert!(result.retention.permits_storage());
        assert_eq!(
            CandidateUsability::ConstraintMismatch,
            candidates(&result)[0].usability()
        );
    }

    #[tokio::test]
    async fn outages_throttling_authentication_and_bad_configuration_preserve_causes() {
        let server = MockServer::start().await;
        let provider = provider(&server, AmazonLocationConfig::default());
        for (status, code, expected, attempts) in [
            (429, "ThrottlingException", GeocodingFailure::Throttled, 3),
            (
                503,
                "InternalServerException",
                GeocodingFailure::Unavailable,
                3,
            ),
            (
                403,
                "AccessDeniedException",
                GeocodingFailure::Authentication,
                1,
            ),
            (
                400,
                "ValidationException",
                GeocodingFailure::Configuration,
                1,
            ),
        ] {
            server.reset().await;
            mount(
                &server,
                ResponseTemplate::new(status).set_body_json(json!({"__type": code,
            "Message": "sensitive provider address and payload"})),
                attempts,
            )
            .await;
            let error = provider.geocode(&request()).await.unwrap_err();
            assert_eq!(expected, error.kind);
            assert!(
                error
                    .source()
                    .unwrap()
                    .downcast_ref::<SdkError<GeocodeError>>()
                    .is_some()
            );
            assert!(!format!("{error:?} {error}").contains("sensitive"));
            assert_eq!(
                attempts as usize,
                server.received_requests().await.unwrap().len()
            );
        }
    }

    #[tokio::test]
    async fn attempt_timeout_and_total_deadline_are_bounded() {
        let server = MockServer::start().await;
        mount(
            &server,
            success(canada(), "Core").set_delay(Duration::from_secs(2)),
            1,
        )
        .await;
        let config =
            AmazonLocationConfig::new(Duration::from_secs(1), Duration::from_millis(30), 1)
                .unwrap();
        let provider = provider(&server, config);
        let start = tokio::time::Instant::now();
        let error = provider.geocode(&request()).await.unwrap_err();
        assert_eq!(GeocodingFailure::Timeout, error.kind);
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(error.source().is_some());
        server.reset().await;
        mount(
            &server,
            success(canada(), "Core").set_delay(Duration::from_secs(2)),
            1,
        )
        .await;
        let provider = super::tests::provider(
            &server,
            AmazonLocationConfig::new(Duration::from_secs(1), Duration::from_secs(1), 3).unwrap(),
        );
        let start = tokio::time::Instant::now();
        let error = provider.geocode(&request()).await.unwrap_err();
        assert_eq!(GeocodingFailure::Timeout, error.kind);
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn unparseable_error_responses_preserve_status_classification_and_cause() {
        for (status, expected) in [
            (200_u16, GeocodingFailure::InvalidResponse),
            (400, GeocodingFailure::Configuration),
            (401, GeocodingFailure::Authentication),
            (403, GeocodingFailure::Authentication),
            (408, GeocodingFailure::Timeout),
            (429, GeocodingFailure::Throttled),
            (502, GeocodingFailure::Unavailable),
            (504, GeocodingFailure::Timeout),
        ] {
            let source: SdkError<GeocodeError> = SdkError::response_error(
                static_error("sensitive provider body"),
                aws_sdk_geoplaces::config::http::HttpResponse::new(
                    status.try_into().unwrap(),
                    "sensitive provider body".into(),
                ),
            );
            let error = map_sdk_error(source);
            assert_eq!(expected, error.kind);
            assert!(
                error
                    .source()
                    .unwrap()
                    .downcast_ref::<SdkError<GeocodeError>>()
                    .is_some()
            );
            assert!(!format!("{error:?} {error}").contains("sensitive"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn concurrency_queue_is_included_in_total_deadline() {
        let server = MockServer::start().await;
        let provider = provider(&server, AmazonLocationConfig::default());
        let _permits = provider
            .in_flight
            .acquire_many(MAX_IN_FLIGHT as u32)
            .await
            .unwrap();
        let error = provider.geocode(&request()).await.unwrap_err();
        assert_eq!(GeocodingFailure::Timeout, error.kind);
        assert!(
            error
                .source()
                .unwrap()
                .downcast_ref::<tokio::time::error::Elapsed>()
                .is_some()
        );
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn provider_text_bound_counts_unicode_characters_without_truncation() {
        let server = MockServer::start().await;
        let provider = provider(&server, AmazonLocationConfig::default());
        let too_long = GeocodingRequest::new(AddressText::new("東".repeat(201)).unwrap());
        assert_eq!(
            GeocodingFailure::UnsupportedInput,
            provider.geocode(&too_long).await.unwrap_err().kind
        );
        assert!(server.received_requests().await.unwrap().is_empty());
        mount(&server, success(json!({"ResultItems": []}), "Core"), 1).await;
        let accepted = GeocodingRequest::new(AddressText::new("東".repeat(200)).unwrap());
        assert!(matches!(
            provider.geocode(&accepted).await.unwrap().outcome,
            GeocodingOutcome::NoMatch
        ));
        let body: Value =
            serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
        assert_eq!(accepted.query().as_str(), body["QueryText"]);
    }

    #[test]
    fn configuration_is_validated_and_inherited_request_bounds_are_overridden() {
        for (deadline, attempt, tries) in [
            (0, 1, 1),
            (31, 1, 1),
            (1, 0, 1),
            (1, 2, 1),
            (1, 1, 0),
            (1, 1, 4),
        ] {
            assert!(
                AmazonLocationConfig::new(
                    Duration::from_secs(deadline),
                    Duration::from_secs(attempt),
                    tries
                )
                .is_err()
            );
        }
        let config = AmazonLocationConfig::default();
        let client = sdk_client(ENDPOINT);
        let client = Client::from_conf(
            client
                .config()
                .to_builder()
                .retry_config(RetryConfig::standard().with_max_attempts(100))
                .timeout_config(aws_sdk_geoplaces::config::timeout::TimeoutConfig::disabled())
                .build(),
        );
        let provider = AmazonLocationGeocoder::new(client, config).unwrap();
        assert_eq!(
            3,
            provider
                .client
                .config()
                .retry_config()
                .unwrap()
                .max_attempts()
        );
        let timeouts = provider.client.config().timeout_config().unwrap();
        assert_eq!(Some(Duration::from_secs(6)), timeouts.operation_timeout());
        assert_eq!(
            Some(Duration::from_secs(2)),
            timeouts.operation_attempt_timeout()
        );
        let wrong_region = Client::from_conf(
            sdk_client(ENDPOINT)
                .config()
                .to_builder()
                .region(Region::new("ap-southeast-1"))
                .build(),
        );
        assert!(
            AmazonLocationGeocoder::new(wrong_region, AmazonLocationConfig::default()).is_err()
        );
    }

    #[test]
    fn zero_zero_is_valid_and_unknown_precision_does_not_become_domain_precision() {
        let item = GeocodeResultItem::builder()
            .place_id("synthetic-zero")
            .place_type(PlaceType::PointAddress)
            .title("synthetic")
            .set_position(Some(vec![0.0, 0.0]))
            .build()
            .unwrap();
        let response = GeocodeOutput::builder()
            .pricing_bucket("Core")
            .result_items(item)
            .build()
            .unwrap();
        let result =
            mapping::map_response(response, &request(), ResultRetention::SingleUse).unwrap();
        let position = candidates(&result)[0]
            .geography()
            .and_then(DerivedGeography::position)
            .unwrap();
        assert_eq!(GeoPoint::new(0.0, 0.0).unwrap(), position.point());
        assert_eq!(SpatialPrecision::Premises, position.precision());
    }

    async fn mount_place(server: &MockServer, response: ResponseTemplate) {
        Mock::given(method("GET"))
            .and(path("/v2/place/synthetic-place"))
            .respond_with(response)
            .expect(1)
            .mount(server)
            .await;
    }

    fn place_lookup_request() -> GeocodingRequest {
        GeocodingRequest::new(AddressText::new("Synthetic Street 1, Berlin").unwrap())
            .with_language(localization::Language::De)
    }

    fn place() -> PlaceReference {
        PlaceReference::new("synthetic-place").unwrap()
    }

    #[tokio::test]
    async fn should_look_up_a_picked_place_for_storage_when_resolving_a_selection() {
        use geo_service::resolution::{
            ResolutionInput, ResolutionScope, ResolutionStatus, RetentionPurpose, ScopeKind,
            evaluate_selected_place,
        };
        let server = MockServer::start().await;
        let provider = provider(
            &server,
            AmazonLocationConfig::default().with_retention(ResultRetention::Storage),
        );
        mount_place(
            &server,
            success(
                json!({"PlaceId": "synthetic-place", "PlaceType": "PointAddress",
                "Title": "Synthetic Street 1", "Position": [13.4, 52.5],
                "Address": {"Country": {"Code2": "DE", "Code3": "DEU"}, "PostalCode": "10115"}}),
                "Stored",
            ),
        )
        .await;
        let request = place_lookup_request();
        let PlaceLookup::Found(result) = provider.look_up_place(&place(), &request).await.unwrap()
        else {
            panic!("expected the looked-up place");
        };
        let candidate = &candidates(&result)[0];
        assert_eq!("PLACES_V2_GET_PLACE", candidate.provenance().product);
        assert_eq!("synthetic-place", candidate.provenance().external_reference);
        let sent = &server.received_requests().await.unwrap()[0];
        let query = sent.url.query().unwrap_or_default();
        assert!(query.contains("intended-use=Storage"), "{query}");
        assert!(query.contains("language=de"), "{query}");
        let input = ResolutionInput::new(
            request,
            ResolutionScope::new(
                ScopeKind::User,
                Some("01900000-0000-7000-8000-000000000008".parse().unwrap()),
            )
            .unwrap(),
            RetentionPurpose::UserLocation,
        )
        .unwrap()
        .with_selected_place(place());
        let evidence = evaluate_selected_place(&input, result, TERMS_PROFILE).unwrap();
        assert_eq!(ResolutionStatus::Accepted, evidence.status);
        assert!(
            evidence.candidates[evidence.accepted_index.unwrap()]
                .geography
                .position()
                .is_some()
        );
    }

    #[tokio::test]
    async fn should_report_an_unknown_place_when_the_provider_rejects_the_reference() {
        for (status, code) in [
            (400, "ValidationException"),
            (404, "ResourceNotFoundException"),
        ] {
            let server = MockServer::start().await;
            let provider = provider(&server, AmazonLocationConfig::default());
            mount_place(
                &server,
                ResponseTemplate::new(status)
                    .insert_header("x-amzn-ErrorType", code)
                    .set_body_json(json!({"message": "synthetic"})),
            )
            .await;
            assert!(matches!(
                provider
                    .look_up_place(&place(), &place_lookup_request())
                    .await
                    .unwrap(),
                PlaceLookup::Unknown
            ));
        }
        let server = MockServer::start().await;
        let provider = provider(&server, AmazonLocationConfig::default());
        mount_place(
            &server,
            ResponseTemplate::new(403)
                .insert_header("x-amzn-ErrorType", "AccessDeniedException")
                .set_body_json(json!({"message": "synthetic"})),
        )
        .await;
        assert_eq!(
            GeocodingFailure::Authentication,
            provider
                .look_up_place(&place(), &place_lookup_request())
                .await
                .unwrap_err()
                .kind
        );
    }

    #[tokio::test]
    async fn should_refuse_storage_when_the_picked_place_is_in_japan() {
        let server = MockServer::start().await;
        let provider = provider(
            &server,
            AmazonLocationConfig::default().with_retention(ResultRetention::Storage),
        );
        mount_place(
            &server,
            success(
                json!({"PlaceId": "synthetic-place", "PlaceType": "PointAddress",
                "Title": "Synthetic", "Position": [139.7, 35.7],
                "Address": {"Country": {"Code2": "JP", "Code3": "JPN"}}}),
                "Stored",
            ),
        )
        .await;
        assert_eq!(
            GeocodingFailure::StorageNotPermitted,
            provider
                .look_up_place(&place(), &place_lookup_request())
                .await
                .unwrap_err()
                .kind
        );
    }
}
