# API contract changelog

Only document REST API contract and user-visible behavior changes here. No internal changes.

## 2026-12-16 — Price and availability in saved-search emails (#3414)

- **Changed:** each card of the saved-search digest email shows the listing's price under its title, as the provider published it when the match was found: an amount, a range or "Price on request". A listing with no price shows none, and an auction lot with only an estimate shows none.
- **Changed:** a digest card also names the availability, but only when it changes how the piece can be had: limited availability, reserved, back order, made to order, pre-order or presale. A plainly available or in-stock piece, and one with no stated availability, shows none.
- **Changed:** prices in notification emails use the digit conventions of the email's language: `1.234,50 €` in German and Italian, `1,234.50 €` in English, `1 234,50 €` in French (with no-break spaces) and `1.234,50 €` in Spanish, which leaves four-digit amounts whole (`1234,50 €`). Thousands are grouped, so `1000,00 €` becomes `1.000,00 €`, and the decimal separator follows the language rather than the currency: an English email shows `10.00 €` where it showed `10,00 €`. Currency symbols and their placement are unchanged. This covers the watchlist price emails as well.
- **Removed:** the email for a single saved-search match, with its sender name `Search Filter Notification | Aura Historia`. Saved-search email is the digest only, as it has been for every match found by scheduled matching. A match recorded without a run now creates its in-app notification only.
- The notification payload of `GET /v1/me/notifications` and the MCP `listNotifications` is unchanged.

## 2026-12-16 — Approve or reject a content notice (#3366)

- **Additive:** `POST /v1/admin/content-notices/{contentNoticeId}/decision` (`adminDecideContentNotice`) takes `outcome` (`APPROVED` or `REJECTED`), `rejectionReason` and `expectedVersion`. `rejectionReason` is required for `REJECTED` and refused for `APPROVED`; it is trimmed, 1–5000 characters, and may hold line breaks and tabs but no other control characters. The answer is `200` with `contentNoticeId`, `state`, `version` and `decision` (`outcome`, `decidedAt`, `decidedBy`, `removalEffect` for an approval, `rejectionReason` for a rejection). A decision is final: a decided notice returns `409 CONTENT_NOTICE_ALREADY_DECIDED`, and a stale `expectedVersion` returns `409 CONTENT_NOTICE_CONCURRENCY_CONFLICT` pointing at `/expectedVersion`; a target changed meanwhile returns the same code without that pointer. An invalid field returns `400 CONTENT_NOTICE_INVALID_FIELD` with its JSON pointer. Every response sends `Cache-Control: no-store`. An approval withdraws the ListingSource or takes the listing down with reason `CONTENT_NOTICE` in the same transaction, and `removalEffect` (`REMOVED`, `ALREADY_REMOVED`, `TARGET_NOT_FOUND`) records what it found. Every decision emails a notifier who gave an address ([states](content-notices.md#states)).
- **Access:** deciding requires the `ADMIN` role and, for delegated access tokens, the new scope `content-notices:write`, which personal access tokens and registered OAuth clients can request. Service and system principals are refused with `403`.
- **Additive:** `GET /v1/admin/content-notices/{contentNoticeId}` (`adminGetContentNotice`) carries `decision` once the notice is decided; `decisionEmail` (`status`, `attempts`, `deliveredAt`, like `receipt`) when a decision email was enqueued; `removal` for an approved notice (`inForce`, and `listingJob` while the ListingSource is withdrawn for the notice); and `currentTarget.listingSource.lifecycle`.
- **Additive:** `GET /v1/admin/content-notices` (`adminSearchContentNotices`) accepts `state` (`SUBMITTED`, `APPROVED` or `REJECTED`). A `searchAfter` cursor issued before this release returns `400 BAD_QUERY_PARAMETER_VALUE`; start again from the first page.
- **Changed:** the `state` of a content notice in the admin list and detail is `APPROVED` or `REJECTED` once decided, where it was always `SUBMITTED`.
- **Admin overview:** `GET /v1/admin/overview` (`getAdminOverview`) counts `contentNotices.byState.approved` and `contentNotices.byState.rejected` beside `submitted`, the open notices. `schemaVersion` stays `1`.

## 2026-12-15 — Stored title typography in history and notifications (#3407)

- **Fixed:** `GET /v1/product-listings/{productListingId}/history` (`getProductListingHistory`, also an MCP tool) no longer fails for a listing whose history holds a title change that differed only by decorative typography, such as `𝐕𝐚𝐬𝐞` to `Vase`, or whose title had no text but pictographs on one side, such as `🌿` to `Vase`. Normalization presents the texts the way it does for every other response since #2201, and the whole history request failed. The first entry is returned as `TITLE_CHANGED` with equal `previous` and `current`, the second with `previous` absent.
- **Fixed:** notifications created before #2201 return their listing titles in normalized form, like every other response: styled letters and digits are ordinary text and emoji and ornamental symbols are removed, and a title with no text left is absent, so the title in another language is shown instead. This covers `GET /v1/me/notifications` (`listNotifications`, also an MCP tool) and the titles in notification emails. No field or shape changed.

## 2026-12-15 — Taken-down listings are hidden (#3399)

- **Changed:** while a product listing is taken down, `GET /v1/product-listings/{productListingId}/history` (`getProductListingHistory`) and `GET /v1/product-listings/{productListingId}/similar` (`getSimilarProductListings`) return `404 PRODUCT_LISTING_NOT_FOUND`, like its public detail, instead of its history or similar listings.
- **Changed:** while a product listing is taken down, `GET /v1/me/watchlist` (`getWatchlistProductListings`), `GET /v1/me/search-filters/{userSearchFilterId}/matches` (`listSearchFilterMatches`) and `GET /v1/me/notifications` (`listNotifications`) leave it, its matches and its notifications out, with no placeholder, and `PATCH /v1/me/watchlist/{productListingId}` (`patchWatchlistProduct`) returns `404 PRODUCT_LISTING_NOT_FOUND` for its entry. A notification email of it that is still pending is not sent. Its watchlist entries count toward no watchlist quota. Lifting the takedown shows everything again; nothing is deleted. Administrator reads still show the listing, and partner reads still show it as `WITHDRAWN`.
- **MCP:** `getProductListingHistory`, `getSimilarProductListings`, `getWatchlistProductListings`, `patchWatchlistProduct`, `listSearchFilterMatches` and `listNotifications` hide a taken-down listing the same way. No tool was renamed or removed, and their descriptions are unchanged.

## 2026-12-14 — Durable product listing takedown (#3365)

- **Additive:** `POST /v1/admin/product-listings/{productListingId}/takedown` (`takeDownAdminProductListing`) and `POST /v1/admin/product-listings/{productListingId}/takedown/lift` (`liftAdminProductListingTakedown`) take `{ "expectedVersion": n }` and answer `200` with `productListingId`, the resulting `expectedVersion` and `outcome` (`CHANGED` or `UNCHANGED`), like restore. They need the `ADMIN` role and `product-listings:write`, refuse service and system principals with `403`, return `409 PRODUCT_LISTING_CONCURRENCY_CONFLICT` for a stale version, and always send `Cache-Control: private, no-store`. Taking down withdraws the listing and keeps it withdrawn until the takedown is lifted; taking down a taken-down listing keeps the first takedown. Lifting restores it like an explicit restore, with unknown availability, and returns `409 LISTING_SOURCE_WITHDRAWN` while its ListingSource is withdrawn ([takedown](product-listing.md#takedown)).
- **Additive:** `GET /v1/admin/product-listings/{productListingId}` (`getAdminProductListing`) carries `takedown` (`reason` `ADMIN` or `CONTENT_NOTICE`, `contentNoticeId` for `CONTENT_NOTICE`, `takenDownAt`, `takenDownBy`) while the listing is taken down. Partner reads do not carry it.
- **Changed:** while a listing is taken down, `POST /v1/admin/product-listings/{productListingId}/restore` (`restoreAdminProductListing`) and `POST /v1/listing-sources/{listingSourceId}/product-listings/{productListingId}/restore` (`restorePartnerProductListing`) return `409 PRODUCT_LISTING_TAKEN_DOWN`, and an entry of `PUT /v1/listing-sources/{listingSourceId}/product-listings` (`putPartnerProductListings`) for it fails with `PRODUCT_LISTING_TAKEN_DOWN` instead of restoring it. Asynchronous upserts, crawled, Shopify and WooCommerce updates and the reinstatement of its ListingSource leave it withdrawn and unchanged.

## 2026-12-14— Withdraw and reinstate a ListingSource (#3364)

- **Additive:** `POST /v1/admin/listing-sources/{listingSourceId}/withdraw` (`adminWithdrawListingSource`) and `POST /v1/admin/listing-sources/{listingSourceId}/reinstate` (`adminReinstateListingSource`) take `{ "expectedVersion": n }` and answer `200` with `listingSourceId`, `lifecycle`, the resulting `expectedVersion` and `outcome` (`CHANGED` or `UNCHANGED`). They need the `ADMIN` role and `listing-sources:write`, refuse internal principals with `403`, return `409 LISTING_SOURCE_CONCURRENCY_CONFLICT` for a stale version, and always send `Cache-Control: no-store`. Withdrawing hides the source publicly, refuses its ingestion with its configuration kept and withdraws its listings in the background; reinstating restores the listings that withdrawal withdrew and nothing changed or withdrew again since, with unknown availability like any restore ([listing sources](listing-sources.md)).
- **Additive:** `GET /v1/admin/listing-sources/{listingSourceId}` (`adminGetListingSource`) carries `lifecycle` (`ACTIVE` or `WITHDRAWN`), `version`, `withdrawal` (`reason`, `contentNoticeId` for `CONTENT_NOTICE`, `withdrawnAt`, `withdrawnBy`) while withdrawn, and `listingJob` (`action`, `state`, `processed`, `changed`, `total`, `failedAttempts`, `scheduledAt`, `completedAt`) once the source was first withdrawn. `GET /v1/admin/listing-sources` (`adminSearchListingSources`) accepts `lifecycle` and carries `lifecycle` on every item.
- **Changed:** a withdrawn ListingSource is not found by `GET /v1/listing-sources/by-slug/{listingSourceSlugId}` (`getPublicListingSourceBySlug`), is left out of `GET /v1/listing-sources` (`searchPublicListingSources`, items and `total`), of `GET /v1/listing-sources/coverage` (`getPublicListingSourceCoverage`) and, after its next refresh, of `GET /v1/overview` (`getPublicOverview`), and is no longer resolved for saved-search filters. The Auctions of a withdrawn ListingSource are left out of `GET /v1/auctions` (`listAuctions`) and not found by `GET /v1/auctions/{auctionId}` (`getAuction`) and `GET /v1/auctions/{auctionId}/product-listings` (`getAuctionCatalogue`).
- **Changed:** partner writes to a withdrawn ListingSource are refused with `403 FORBIDDEN`: the partner product-listing batch, PATCH, DELETE and restore operations, `changeProductListingDelivery` and the ingestion configuration PUTs. Partner reads, `getProductListingDelivery` included, keep working. Asynchronous partner commands of a withdrawn source complete without effect. A signed WooCommerce delivery for a withdrawn source is acknowledged without effect.
- **Changed:** `POST /v1/admin/product-listings/{productListingId}/restore` (`restoreAdminProductListing`) returns `409 LISTING_SOURCE_WITHDRAWN` for a listing of a withdrawn ListingSource; reinstating the source restores the listings its withdrawal withdrew.
- **Changed:** withdrawing a product listing that its ListingSource's withdrawal withdrew (`withdrawAdminProductListing`, `withdrawPartnerProductListing`), while the source is withdrawn or before its reinstatement restores the listing, keeps it withdrawn after the reinstatement; the response is unchanged.
- **Changed:** `POST /v1/admin/listing-sources` (`adminCreateListingSource`) and approving a partnership application that proposes a new ListingSource (`adminDecidePartnershipApplication`) return `409 LISTING_SOURCE_WITHDRAWN` when a withdrawn ListingSource already lists the same site; the detail names that source, which an administrator reinstates instead.
- **MCP:** the public tools built on these reads (`searchPublicListingSources`, `getPublicListingSourceBySlug`, `getPublicListingSourceCoverage`, `getPublicOverview`, `listAuctions`, `getAuction`, `getAuctionCatalogue`) hide withdrawn sources and their Auctions the same way. No tool was renamed or removed, and their descriptions are unchanged.

## 2026-12-14 — Watchlist loads again (#3384)

- **Fixed:** `GET /v1/me/watchlist` (`getWatchlistProductListings`) no longer times out with `503`, as every request had since 2026-12-12 (#3355). The response is unchanged.

## 2026-12-13 — Geography attribution need not be shown on screen (#3344)

- **Clarified:** the `attribution` (`provider`, `attributionUrl`) of user addresses (`UserAddressAttribution`), address suggestions (`suggestAddresses`), delivery assessments (`DeliveryAssessmentAttribution`) and public locations (`PublicLocationAttribution`: party locations and the `location` of `getPublicListingSourceBySlug`) is still sent exactly as before. A client satisfies it (AWS Service Terms §82.10) with a conspicuous link to the attribution page in its end-user terms or product documentation; it need not display it next to the geography or the suggestions. It must still never remove or obscure a copyright notice the data carries (the backend sends none today). This supersedes "Display it next to that geography" in the 2026-11-29 entry (#3186) and the `swagger.yaml` descriptions that said the same. Stored geocoding results may also be shown on a map, including another provider's. No field, value or response changed.

## 2026-12-13 — Password reset after Cognito's email changed (#3308)

- **Fixed:** a password reset no longer fails when the account's email in Cognito changed after sign-up, through a Google or Facebook sign-in that brought a changed provider address or through `UpdateUserAttributes`. The account keeps the email it registered with, which `email` of `GET /v1/me/account` (`getUserAccount`) returns and the backend's emails and newsletter consent use; Cognito signs the user in and sends its codes with its own copy. Changing the account's email is not supported; changing the sign-in email in Cognito does not change it.

## 2026-12-12 — Sign-up refuses disposable email addresses (#3360)

- **Changed:** sign-up refuses an email at a disposable email domain, a throwaway mailbox such as `byom.de` or `mailinator.com`, or at a subdomain of one, in any letter case, native and through Google or Facebook alike, before the account is created. Cognito reports it as a pre-sign-up failure whose message contains `disposable email addresses are not accepted`: a `UserLambdaValidationException` for native sign-up, the `error_description` of the redirect for a federated one. Existing accounts are not checked and keep signing in as before, but a first Google sign-in that would link to an account at such a domain is refused the same way; a Facebook one, already refused for an existing account, now gets this message. Addresses with a `+` tag are still accepted.
- **Changed:** sign-up refuses an email with display text, spaces or angle brackets, such as `Jane <jane@example.com>` or `"<jane>"@example.com`, as `email address is invalid`. Existing accounts holding such an address are unaffected.

## 2026-12-12 — Dealer profiles pin every stock site (#3352)

- **Changed:** `location` of `GET /v1/listing-sources/by-slug/{listingSourceSlugId}` (`getPublicListingSourceBySlug`) carries `point` and `precision` for a `DEALER` source also when its site's roles are `REGISTERED_ADDRESS` or `WAREHOUSE`, not only `BUSINESS_PREMISES`. The point must still have `PREMISES` precision; a site whose only role is `CORRESPONDENCE` gets none, and other source types keep the business-premises rule. Response shapes, caching and errors are unchanged.
- **MCP:** the `getPublicListingSourceBySlug` description says the same. [`mcp-tools.json`](mcp-tools.json) is updated; no tool was renamed or removed.

## 2026-12-12 — Listing geography on listing details (#3354)

- **Additive:** the listing `item` of `GET /v1/product-listings/{productListingId}` (`getProductListing`) and `GET /v1/product-listings/by-slug/{productListingTitleSlugId}` (`getProductListingByTitleSlug`), for anonymous and signed-in requests alike, carries `geography` (`ListingGeographyData`) when the listing has an advertised-inventory geography: the same `locationId`, `basis`, `referenceRelease`, `country` and `subdivision` that geographic search summaries return for it. It never carries `point`, `precision` or `distanceKm`, and is omitted when the listing has none or when only coordinates locate its inventory (neither `country` nor `subdivision` is known). The detail-shaped listings of the watchlist, saved-search matches and the auction catalogue carry it the same way. Caching is unchanged; a geography change already advances `updated`.
- **MCP:** `getProductListing` and `getProductListingByTitleSlug` return the same `geography`, as do the listings of `getWatchlistProductListings`, `patchWatchlistProduct`, `listSearchFilterMatches` and `getAuctionCatalogue`. [`mcp-tools.json`](mcp-tools.json) is updated; no tool was renamed or removed.

## 2026-12-11 — Provider slug `in` reserved for the webapp's provider directory (#3337)

- **Changed:** a ListingSource never gets the `listingSourceSlugId` `in`, because the webapp serves provider pages at `/providers/{slug}` and its country and region directory at `/providers/in/{country}/{region}`. A source whose name slugifies to `in` gets the first free of `in-2`, `in-3`, and so on, as when the slug is taken. This applies to `POST /v1/admin/listing-sources` and to the ListingSource created when a proposed-source partnership application is approved. A source that already holds `in` moves to the first free of those when this release migrates, and its watchlist and saved-search notifications carry the new `listingSourceSlugId`.
- **MCP:** the `getPublicListingSourceBySlug` description names the provider page URL as `/providers/{slug}` instead of `/shops/{slug}`. [`mcp-tools.json`](mcp-tools.json) is updated; no tool was renamed or removed.

## 2026-12-10 — Newsletter confirmation email sent after the request (#2964)

- **Changed:** `PUT /v1/newsletter-subscriptions` (`putNewsletterSubscription`) queues the confirmation email with the request and sends it afterwards. It answers `204` once the request is stored, so the `503 NEWSLETTER_TEMPORARILY_UNAVAILABLE` and `500 NEWSLETTER_INTERNAL_ERROR` answers for email provider failures no longer occur; both remain for storage failures. A provider failure is retried instead of costing one of the address's attempts.
- **Changed:** an `email` the email provider cannot address, one with display text (`Jane <jane@example.com>`), spaces or non-ASCII characters before the `@`, returns `400 BAD_BODY_VALUE` with `source.field` `email` before anything is stored. Display text was accepted before; the other cases failed with `500`. An international domain now works: the email goes to its punycode form, and the subscription is for that converted address, the mailbox the confirmation reaches (a lookalike spelling such as fullwidth `ｅｘａｍｐｌｅ.com` becomes `example.com`).
- **Changed:** the confirmation email greets without the submitted first name. The link and its token format are unchanged.
- **Changed:** sign-up refuses an email with non-ASCII characters before the `@`, which the email provider cannot address, and an invalid one, native and through Google or Facebook alike, before the account is created. Cognito reports it as a pre-sign-up failure whose message contains `email address must use only ASCII characters before the @` or `email address is invalid`: a `UserLambdaValidationException` for native sign-up, the `error_description` of the redirect for a federated one.
- **Changed:** an account keeps an international domain in its punycode form, the form of its newsletter subscription, so `email` of `GET /v1/me/account` (`getUserAccount`) and of the administrator user views returns `ada@xn--mller-kva.example` for `ada@müller.example`, and a Google or Facebook sign-in finds the account by that form. No account may hold an email outside this form, which the release checks: a client that converts could not sign it in, and a first Google or Facebook sign-in would create a separate account for its mailbox.
- **Changed:** Cognito keeps a native sign-up's address as submitted and sends its codes there, so a native sign-up must submit an international domain in punycode; otherwise it is refused with a message containing `email address domain must be in punycode form`. Cognito's managed login page may not convert, so such a sign-up there can be refused. A client converts only a domain with non-ASCII characters, as the WHATWG URL host parser does (`new URL("http://" + domain).hostname`), and refuses one containing `%`, `/`, `\`, `?`, `#`, `:` or `@`; the conversion leaves an ASCII address unchanged, because the user pool compares addresses case-sensitively. Sign-in, sign-up confirmation, resending the code and password reset take the address as the username, so a client converts it the same way there.
- **Changed:** a Google sign-in whose email has an international domain that is not in punycode is not linked to an existing account, because Cognito would copy that address onto it; it fails with the same message, and the user signs in with their password instead.

## 2026-12-09 — Advertised inventory at subdivision or country level (#3189)

- **Additive:** the `advertisedInventory` evidence of `PUT` and `PATCH` `/v1/listing-sources/{listing_source_id}/location-default` and of the admin route `/v1/admin/listing-sources/{listing_source_id}/location-default` accepts an optional `granularity`: `SITE` (the default when omitted), `SUBDIVISION` or `COUNTRY`. A coarser granularity asserts only that the stock is within the selected site's subdivision or country, for example for a dealer with stock at several sites there. `granularity` on `businessAssociation` or an unknown value returns `400`. Responses carry `granularity` on every `advertisedInventory`, `SITE` included.
- **Changed:** listing `geography` in geographic search results of such a source carries the site's country and, for `SUBDIVISION`, its subdivision, but no `point` or `precision`; these listings match the `countries` filter and, for `SUBDIVISION`, the `subdivisions` filter, but never a radius or distance order. `locationId` then names the source's selected site, not the object's site. Responses keep their shape.

## 2026-12-08 — Estimated eligible providers per country in the public coverage (#3295)

- **Additive:** each `byCountry` entry of `GET /v1/listing-sources/coverage` (`getPublicListingSourceCoverage`) can carry `estimatedEligible`, Aura Historia's estimate of how many eligible providers the country has per type (`dealers`, `auctionHouses`, `marketplaces`, `auctionPlatforms`), and `estimatedAt`, when an estimated value of the country last changed. A type that is not estimated is omitted, and both members are omitted for a country without any estimate. The estimates are read in the same snapshot as the counts; the response and its caching are otherwise unchanged. There is no ratio: a monitored count can exceed its estimate, and an estimate of 0 is valid.
- **Changed:** a country with an estimate but no monitored provider is now listed in `byCountry`, with zero counts. `total`, `withoutCountry` and the sums are unchanged.
- **New admin endpoints:** `GET /v1/admin/listing-source-estimates` lists every country's estimates with an administrative `note` and `estimatedAt`; `PUT /v1/admin/listing-source-estimates/{country}` sets or replaces a country's estimates and note whole, and the server sets `estimatedAt` when an estimated value changes (repeating the same values or editing only the note keeps it); `DELETE /v1/admin/listing-source-estimates/{country}` removes a country's estimates and `DELETE /v1/admin/listing-source-estimates/{country}/{listingSourceType}` one type's, which also updates `estimatedAt`. They need an administrator with `listing-sources:read` (GET) or `listing-sources:write` (PUT, DELETE) and answer `no-store`. The `note` is never public.
- **MCP:** `getPublicListingSourceCoverage` returns the new members. [`mcp-tools.json`](mcp-tools.json) is updated; no tool was renamed or removed. The admin endpoints are REST only, like the other administrator operations.

## 2026-12-08 — Public provider coverage for the coverage map (#3292)

- **New endpoint:** `GET /v1/listing-sources/coverage` (`getPublicListingSourceCoverage`) counts the providers Aura Historia monitors, those with at least one ingestion method configured, by type: `total`, `byCountry` (ISO 3166-1 alpha-2, ordered by code) with `withoutCountry`, and within each country `bySubdivision` (ISO 3166-2, ordered by code) with `withoutSubdivision`. Every count names all four types, zeros included; only countries and subdivisions with a monitored provider are listed. The countries plus `withoutCountry` add up to `total`, and each country's subdivisions plus `withoutSubdivision` add up to its `sources`.
- Each request counts the current providers from one snapshot at `asOf`. Providers are located exactly as the `country` and `subdivision` filters of `GET /v1/listing-sources` locate them, so at `asOf` every count equals the `total` of that search with `ingested=true` and the same `type`, `country` and, for a subdivision, `subdivision`. A provider whose location gives a subdivision but no country counts under `withoutCountry`.
- **Access:** anonymous; credentials are not evaluated. Anonymous responses are shared at the edge for five minutes (`public, max-age=0, s-maxage=300, stale-if-error=0`); any `Authorization` header and every error use `private, no-store`. A nonempty query string returns `400 BAD_QUERY_PARAMETER_VALUE`; a temporary failure, a timeout or public source reads at capacity return `503 LISTING_SOURCE_TEMPORARILY_UNAVAILABLE`.
- **MCP:** new public tool `getPublicListingSourceCoverage` with no arguments returns the same representation. [`mcp-tools.json`](mcp-tools.json) is updated.

## 2026-12-08 — Totals and a monitored-provider filter for the public provider search (#3291)

- **Additive:** every response of `GET /v1/listing-sources` (`searchPublicListingSources`) carries a required `total`: the exact number of sources matching `query` and the filters on all pages together, the number a client gets by following `searchAfter` to the end while sources do not change. Each page counts it from the same snapshot as its items, so it can change between pages while sources change; it is 0 for input too short to match.
- **New filter:** `ingested=true` returns only the sources Aura Historia monitors, those with at least one ingestion method configured, whether or not they have listings right now; `ingested=false` returns only sources without one. It combines with `query`, `type`, `country` and `subdivision` and applies to `items` and `total`. Other values or a repeated `ingested` return `400 BAD_QUERY_PARAMETER_VALUE` with `source.field` `ingested`. A `searchAfter` is bound to it like to the other filters; continuations of searches without it stay valid.
- `GET /v1/overview` is unchanged: it still counts sources with at least one live listing. It and the `total` of `ingested=true` count different things and can differ either way.
- **MCP:** `searchPublicListingSources` accepts `ingested` and returns `total`. [`mcp-tools.json`](mcp-tools.json) is updated; no tool was renamed or removed.

## 2026-12-08 — Saved-search matching checks hard requirements one by one (#3288)

- Scheduled saved-search matching and `POST /v1/me/search-filters/preview` now check a filter's hard requirements one by one: each attribute that every `productQuery` alternative names, such as a material, technique or subject, and each requirement or exclusion in `enhancedSearchDescription`, such as "oil on canvas or wood" or "not silver-plated". A listing matches only when it fits the filter and meets every requirement. A material, technique, support, maker, period or size must be stated or shown by the listing; originality, the absence of damage and exclusions fail only when the listing contradicts them. Wishes and preferences are never requirements, and requirements of `enhancedSearchDescription` apply only where the user's tier allows the enhanced description. Previews and runs may therefore leave out listings that fit the subject but not a stated requirement. Because the overall fit is judged together with these checks, its bar is recalibrated for filters with requirements, so they may also include a few listings that were narrowly left out before.
- Request and response shapes are unchanged. The requirements are internal: they are never returned or shown, and the filter keeps, returns and edits its text exactly as written. They are prepared with the English translation when the filter is saved; existing filters gain them over the following scheduled runs and are matched as before until then.
- The admin saved-search overview's `intentTranslation` also counts active saved searches whose translation was made before requirements existed, until a scheduled run prepares them again.

## 2026-12-06 — Administrator read access to every user's search filters (#3263)

- **New endpoint:** `GET /v1/admin/search-filters` (`adminSearchSearchFilters`) lists the search filters of all users in the representation of `GET /v1/me/search-filters/{userSearchFilterId}`, with `userId` naming each owner. Optional `userId` and `state` filters narrow the list; `sort` is `created` or `updated` (default) and `order` `asc` or `desc` (default). Pages use keyset pagination: `size` is clamped to 1–100 (default 21), and the opaque `searchAfter` cursor is omitted on the final page and bound to the filters, sort and order that returned it. No total is returned.
- **New endpoint:** `GET /v1/admin/search-filters/{userSearchFilterId}` (`adminGetSearchFilter`) returns any user's search filter with its `Content-Language` and `Last-Modified` headers, or `404 SEARCH_FILTER_NOT_FOUND`.
- **Access:** both are read-only. They need the administrator role and, for delegated credentials, `search-filters:read`. Responses and errors are `Cache-Control: no-store` and reuse the search-filter problems.

## 2026-12-04 — Daily history in the admin overviews (#3257)

- **Additive:** `GET /v1/admin/users/overview`, `/v1/admin/search-filters/overview`, `/v1/admin/watchlist/overview`, `/v1/admin/listing-sources/overview` and `/v1/admin/product-listings/overview` gain a required `history`: `from` and `to`, the closed UTC days covered, and `days`, the figures recorded for each of them, oldest first, each with its `day` and `asOf`. `to` is the day before the read's UTC day. Each day is recorded once, shortly after it ended, and never recalculated. Levels such as totals, states and active users are counted at `asOf`; flows such as signups, created saved searches, entries and listings, matches and alerts count what was created within the day and still existed at `asOf`. The figures are:
  - **Users:** total, by tier, suspended, signups, deletions, active users and active users by tier (with the day as "today"), marketing consent with its grants and withdrawals, and users with an active saved search, an active watchlist entry, an integration, and an integration used in the last 7 days.
  - **Saved searches:** by state, with notifications, by matching evidence policy, created, matches created, match feedback of the last 30 days, and the matching run whose window ended within the day.
  - **Watchlist:** by state, with notifications, created, watched listings, watched active listings that are sold or unavailable, and price and availability alerts.
  - **ListingSources:** total, by type, and those with a new listing.
  - **ProductListings:** total and by lifecycle (estimated like `counts`), created, and the shares of active listings with images, availability and embedding, with their `measurement`.
- **New query parameter:** these endpoints accept `historyDays`, from 1 to 365 and 30 by default. Any other value returns `400 BAD_QUERY_PARAMETER_VALUE` with `source.field` `historyDays`.
- **Additive:** `GET /v1/admin/overview` gains a required `trends` of the last 30 closed days: users, signups, active users, active saved searches, active watchlist entries, active listings and listings created, each the same figure as in its drill-down's `history`.
- **Missing days:** nothing is backfilled. The first recorded day is the one before the deployment, read by the first maintenance run after it, so its levels include changes up to that run's `asOf`. A day that was not recorded is missing from `days`, not zero. Weekly and monthly views are left to the client.

## 2026-11-30 — Active users in the admin user overview (#3196)

- **Additive:** `GET /v1/admin/users/overview` (`getAdminUserOverview`) gains `activity`: users active today, in the last 7 and in the last 30 UTC days (`active`), and the same per tier (`activeByTier`). A user is active on a day when a request authenticated as them on REST or MCP, with the web app's session or any Aura access token, including those of integrations acting for them. Only the last active day is stored, so these are counts as of the read, not a history; recording starts with this release, so earlier activity is not counted.

## 2026-11-29 — Admin user, saved-search and watchlist overviews (#3192)

- **New endpoint:** `GET /v1/admin/users/overview` (`getAdminUserOverview`, tag `Administration`) returns **live, exact** counts of the current Users from one PostgreSQL snapshot:
  - `accounts`: total, by tier and role, suspended, paying (a paid tier), free users with a Stripe customer (churned subscriptions and abandoned checkouts), and signups in the last 24 hours, 7 days and 30 days;
  - `marketingConsent`: with and without email-marketing consent, consent by tier, and consents granted and withdrawn per window by when the current value last changed. Email-only newsletter subscribers are no Users and are not counted;
  - `engagement`: users with an active watchlist entry, an active saved search, both or neither, and an unexpired personal access token;
  - `integrations`: users by the third-party apps they connected through OAuth client metadata documents, such as ChatGPT or Claude. An integration is the verified host of the app's `client_id` (e.g. `chatgpt.com`, `claude.ai`) with the name the app asserted. The part gives users with and without an integration, with one used in the last 7 days, and with several. It also lists the 25 integrations with the most users, each with its users, users of the last 7 days and users who most likely signed up through it (connected within an hour of creating their account). A user with several integrations counts once per integration;
  - `preferences`: by language, currency and measurement unit (each with a count without one), browsing destination (saved address, by country, none) and users showing unassessed or sensitive content;
  - `deletions`: accounts deleted per window and identity-provider deletions still pending.
- **New endpoint:** `GET /v1/admin/search-filters/overview` (`getAdminSearchFilterOverview`) returns **live** saved-search counts (by state, notifications, matching evidence policy and language, created per window, intent translations pending and failed since the last update), active saved searches per user with the users at their tier's limit, the criteria the active saved searches use, and the latest matching run. `matchStatistics` comes from a **stored calculation, exact as of its `asOf`**, recalculated about every six hours: matches kept, and kept matches by the window they were created in, matches per active saved search in the last 7 days, active saved searches without matches in 30 days, and match feedback (positive, negative, none) of the last 30 days overall and by matching evidence policy.
- **New endpoint:** `GET /v1/admin/watchlist/overview` (`getAdminWatchlistOverview`) returns **live** watchlist counts (by state, notifications, created per window), active entries per user with the users at their tier's limit, and the watched listings: by lifecycle, sold or unavailable, by source type, with several watchers and the most watchers of one listing. `alerts` comes from the same **stored calculation**: watchlist price and availability notifications per window. Stored windows count the matches and notifications still kept at `asOf`; ones deleted by users or with their account, saved search or listing are not counted.
- `matchStatistics` and `alerts` are omitted until the first calculation is stored. Windows count the 24, 168 and 720 hours before the read or `asOf`.
- **Additive:** `GET /v1/admin/overview` gains `users.withMarketingConsent`, `users.signupsLast7Days`, `searchFilters.active` and `watchlist.activeEntries`, each the same figure as in its drill-down. `GET /v1/admin/product-listings/overview` gains `counts`, the ProductListing counts of `GET /v1/admin/overview` with the same estimate rule (and its `503` while a large catalogue has no planner statistics), and `coverage.byAvailability`, the measured shares per availability. `GET /v1/admin/listing-sources/overview` gains `sources.withoutIngestionMethod` and `sources.methodAssignments`, as in `GET /v1/admin/overview`.
- **Access:** the new endpoints need the administrator role and, for delegated credentials, the existing `admin-overview:read` scope. Responses and errors are `Cache-Control: no-store` and reuse the admin overview problems.

## 2026-11-29 — Public location roles and the provider's location on its profile (#3186)

- **Breaking:** items of `GET /v1/party-locations` (`discoverPartyLocations`) no longer carry the free-text `label`. They carry a required `roles` array instead, with the site's structured business use (`BUSINESS_PREMISES`, `WAREHOUSE`, `REGISTERED_ADDRESS`, `CORRESPONDENCE`; possibly empty).
- **Additive:** those items also carry an optional `attribution` (`provider`, `attributionUrl`) whenever any returned country, subdivision or point is derived from geocoding provider evidence. Display it next to that geography.
- **Additive:** `GET /v1/listing-sources/by-slug/{listingSourceSlugId}` (`getPublicListingSourceBySlug`, and the MCP tool of the same name) returns the new `PublicListingSourceProfileData`: the source card plus an optional `location` taken from the source's location default. It has `country`, `subdivision`, `roles` and `attribution`, and `point` with `precision` only when the site's roles include `BUSINESS_PREMISES` and the point has `PREMISES` precision. It never has address text. `attribution` is present only when a returned value is provider-derived. `location` is omitted when the source has no default, the default asserts neither business association nor advertised inventory, the selected site is retired or the site has no public geography. Caching and errors are unchanged.

## 2026-11-29 — Public provider directory filters (#3185)

- **New filters:** `GET /v1/listing-sources` (`searchPublicListingSources`) accepts `type` (repeatable, any of `DEALER`, `AUCTION_HOUSE`, `MARKETPLACE`, `AUCTION_PLATFORM`), `country` (uppercase ISO 3166-1 alpha-2) and `subdivision` (ISO 3166-2). They combine with each other and with `query`. A source is located by its location default, derived like the administrator `country` filter; a source without one never matches `country` or `subdivision`. A `subdivision` outside the given `country`, an unknown code or type, or a repeated `country`/`subdivision` returns `400 BAD_QUERY_PARAMETER_VALUE` with that parameter as `source.field`.
- **Ordering and paging:** unchanged. Browsing stays alphabetical, text matches keep their ranking, and anonymous responses keep `s-maxage=300`. A `searchAfter` is bound to the filters as well as to `query` and `size`; one used with other filters returns `400`. Continuations of unfiltered searches issued before this change stay valid.
- **Additive:** `PublicListingSourceData` has a required `type` and optional `country` and `subdivision`, where the source is located. Like other absent values they are omitted, not `null`, when the source has no location default or the fact is unknown. This applies to `GET /v1/listing-sources`, `GET /v1/listing-sources/by-slug/{listingSourceSlugId}` and the `listingSources` of saved search filters.
- **MCP:** `searchPublicListingSources` accepts `type` (array), `country` and `subdivision`, and `searchPublicListingSources`, `getPublicListingSourceBySlug` and the saved-search tools return the new fields. [`mcp-tools.json`](mcp-tools.json) is updated; no tool was renamed or removed.

## 2026-11-29 — Admin ListingSource and ProductListing overviews (#3181)

- **New endpoint:** `GET /v1/admin/listing-sources/overview` (`getAdminListingSourceOverview`, tag `Administration`) returns `sources`, which is **live and exact**: the total, by type, by country (with `withoutCountry`) and by platform technology (with `withoutPlatformTechnology`). It also returns `listingStatistics`, which comes from a **stored calculation, exact as of its `asOf`**, recalculated about every six hours. That calculation gives, overall and by source type:
  - **Presence:** sources with active listings, with only withdrawn listings, and without listings.
  - **Listings per source:** mean, median, p90 and max of the total, active, withdrawn, active sold-out/unavailable/out-of-stock and other active listing counts.
  - **Activity:** listings created in the last 7 days, sources that added listings in that time, and quiet sources, which have active listings but created none in 30 days.

  `listingStatistics` is omitted until the first calculation is stored.
- **New endpoint:** `GET /v1/admin/product-listings/overview` (`getAdminProductListingOverview`, tag `Administration`) returns **live** content statistics of the active ProductListings, overall and by source type:
  - title and description length in characters, and image count, each as mean, p10, median and p90;
  - the shares of listings with a title, description, image, availability and search embedding, and by asking-price kind.

  `measurement` is `EXACT` when every active listing was measured. It is `SAMPLE` from an estimated 100,000 ProductListings on: each request then measures a stable random sample of about 10,000 listings and the figures are approximate.
- **Access:** both endpoints need the administrator role and, for delegated credentials, the existing `admin-overview:read` scope. Responses and errors are `Cache-Control: no-store` and reuse the `ADMIN_OVERVIEW_TEMPORARILY_UNAVAILABLE` and `ADMIN_OVERVIEW_INTERNAL_ERROR` problems of `GET /v1/admin/overview`, which is unchanged.

## 2026-11-28 — Parties the caller may manage (#3174)

- **New endpoint:** `GET /v1/me/parties` (`getMyManagedParties`, tag `Party`) returns `{ items, next? }` with the Parties whose locations the signed-in user may currently manage, so partner dashboards can find the `party_id` for `/v1/parties/{party_id}/locations` without admin endpoints. Each item has `partyId`, `name` and `access`, which lists every current basis: `PARTNERSHIP_MEMBER` (membership in the Party's active partnership, with or without source grants) and/or `LOCATION_GRANT` (an explicit location-management grant).
- **Authority:** the same rules as `listPartyLocations`, rechecked on every page; suspended users, dissolved partnerships, removed memberships and revoked grants drop out. Administrator authority is not enumerated. A caller who manages no Party gets `200` with an empty `items`, not `403`. Delegated credentials without `parties:read` get `403 FORBIDDEN`.
- **Paging:** `size` (default 50, 1–100) and opaque `after`; follow `next` until absent. Ordered by Party name (bytewise) and ID. Continuations are bound to the caller; another caller's continuation, an invalid `size` or an unknown parameter returns `400 BAD_QUERY_PARAMETER_VALUE`. Responses and errors are `Cache-Control: no-store`.

## 2026-11-28 — Operator Party on administered ListingSources (#3175)

- **Additive:** every item of `GET /v1/me/listing-sources` (`getMyListingSources`) now carries a required `operatorPartyId`, the Party that operates the source, so a client can offer that Party's locations as the source's sites. It is context only; operations on the source still verify that the caller administers it. Authorization, ordering and continuations are unchanged.

## 2026-11-28 — Plan limits: no monthly match limit, more saved searches and watchlist entries (#3176)

- **Behavior change:** Free no longer limits saved-search matches per month. Free users get a notification for every match and see every matched listing in full in detail, search, similar listings, watchlist, auction catalogues, saved-search matches and the matching MCP tools; listings are no longer replaced by a `Hidden` placeholder pointing to the pricing page. Matches suppressed before this change get no notification now, but they become visible.
- **Limits raised:** active saved searches are limited to 3 on `FREE` (was 1) and 7 on `PRO` (was 5); `ULTIMATE` stays at 20. Active watchlist entries are limited to 50 on `FREE` (was 20) and 200 on `PRO` (was 100); `ULTIMATE` stays unlimited. One more still returns `422 SEARCH_FILTER_QUOTA_EXCEEDED` or `WATCHLIST_QUOTA_EXCEEDED`. Saved searches and watchlist entries that a lower limit deactivated earlier stay inactive until the user reactivates them or the tier changes.
- **Deprecated:** `userState.searchFilter.hidden` is always `false` and marked `deprecated`. It will be removed in a later release; stop reading it.

## 2026-11-28 — Stricter saved-search matching

- **Behavior change:** saved-search matching and `POST /v1/me/search-filters/preview` accept a listing only when the classifier is more confident that it fits the search (threshold raised from 0.5 to 0.7). Users get fewer listings that only resemble what they searched for, such as an icon or print for an oil-painting search, and slightly fewer borderline correct ones. Request and response shapes are unchanged; existing matches stay.

## 2026-11-24 — Listings stay in semantic search while their content changes (#3115)

- **Behavior change:** after a title, description or image change, a listing keeps its previous embedding until the new one is ready, instead of losing it until then. Semantic product search, saved-search matching and `GET /v1/product-listings/{productListingId}/similar` (MCP `getSimilarProductListings`) therefore keep finding the listing, and its similar listings keep answering `200` rather than `202 Accepted` (MCP: `EMBEDDING_PENDING`), while the change is processed.
- **Behavior change:** a change that does not alter what the embedding sees meaningfully, such as different case, punctuation or whitespace, a small edit of the description, a change to images after the first or the same first image under a new URL, keeps the current embedding instead of computing a new one.

## 2026-11-24 — No enrichment for listings that are not for sale (#3114)

- **Behavior change:** listings whose availability is `SOLD_OUT`, `OUT_OF_STOCK` or `UNAVAILABLE`, and withdrawn listings, are no longer embedded or title-translated, including after a title, description or image change. When such a listing returns to sale, for example from `SOLD_OUT` to `IN_STOCK` or to no availability, or is restored for sale, it is embedded and translated then. Embeddings and translations a listing already has are kept until its content changes.
- **Similar listings:** `GET /v1/product-listings/{productListingId}/similar` and the `getSimilarProductListings` MCP tool return `200` with an empty list (MCP: `READY` with no items) for such a listing without an embedding, instead of `202 Accepted` (MCP: `EMBEDDING_PENDING`), because no embedding is scheduled.
- **Titles:** detail, watchlist and other reads of such a listing without translations of its current title show the original title in every language until it returns to sale.

## 2026-11-23 — Submitted subdivisions no longer block address geocoding (#3122)

- **Behavior change:** a user address or Party location submitted with a `subdivision` can now be accepted by geocoding. The provider usually derives no subdivision, and that missing fact used to count as a contradiction, so the location always stayed `AMBIGUOUS` and a user address had no accepted geography. Only a known, different subdivision now contradicts a submitted one, for a picked `placeId` as well.
- **Unchanged:** the submitted country must still be confirmed by the provider, and a user address still needs a matching postal code when it has one. Accepted geography never carries the submitted subdivision, because the provider did not derive it. Results recorded before this change keep their status until the address changes or its resolution is requeued.

## 2026-11-23 — Sold, out-of-stock and unavailable listings leave discovery (#3113)

- **Behavior change:** search (`GET /v1/product-listings` and the search MCP tool), similar listings (`GET /v1/product-listings/{productListingId}/similar`), saved-search previews and saved-search matching no longer return listings whose availability is `SOLD_OUT`, `OUT_OF_STOCK` or `UNAVAILABLE`. Listings without an availability assertion and `RESERVED` listings are still returned. A listing reappears when its availability changes back, for example from `OUT_OF_STOCK` to `IN_STOCK`. Totals shrink accordingly. Detail, history, watchlists, auction catalogues and existing saved-search matches are unchanged.
- **Filters:** `availability` still accepts `SOLD_OUT`, `OUT_OF_STOCK` and `UNAVAILABLE` in search and saved searches, including saved searches that already use them, but these values match nothing. `orderability=NOT_ORDERABLE` now matches only `RESERVED` listings. Request shapes are unchanged.
- **Valuation:** search, similar-listing and preview results are always valued at current FX (`priceValuation.type` `CURRENT`); `SALE_OBSERVATION` remains possible only where a sold listing is still shown, such as detail and watchlists. A `price` filter compares only current asking prices.
- **Public overview:** `GET /v1/overview` counts are unchanged and still include `ACTIVE` listings whatever their availability, so they include listings search omits.

## 2026-11-23 — Asking-price ranges (#3107)

- **New price kind:** `ProductListingPriceData` gains `{"type":"RANGE","currency","min","max"}`, an asking price between two amounts in minor units. It appears wherever a listing price does: listing detail, search, similar listings, watchlist, saved-search matches, auction catalogues, notifications, admin and partner management reads, and the matching MCP tools. Clients that switch on `type` must handle `RANGE` (for example render `€1,000.00 – €1,500.00`). Converted display prices of a range keep its shape; a range whose bounds round to one amount in the display currency is shown as `MONETARY`.
- **Writes:** partner create/update/upsert (synchronous and async) and admin `PATCH /v1/admin/product-listings/{productListingId}` accept `RANGE`. `min` must be below `max`, both at most 9223372036854775807; otherwise the request returns `400 BAD_BODY_VALUE` (the admin route names `source.field` `price`).
- **Search and saved searches:** a `price[min]`/`price[max]` filter matches a range listing when the range overlaps the filter. Single prices match as before.
- **History:** a main-price `display` now carries the source's `type` (`MONETARY` or `RANGE`) and, for a range, `min` and `max` instead of `amount`. Estimate displays are unchanged.
- **Notifications:** `WATCHLIST_PRICE_CHANGED` fires for any change of the asking price, including a range bound or a transition between kinds; `oldPrice`/`newPrice` may be `RANGE`.
- **Crawled prices:** listings whose source states a range (`€ 1.000 – 1.500`, `from £1,200 to £1,500`) now store that range instead of one bound or failing; text that looks like a range but cannot be one is rejected with the persisted diagnostic `PRICE_RANGE_INVALID`.

## 2026-11-23 — Search filter PATCH null rules in the OpenAPI contract (#3096)

- **Contract correction, no behavior change:** `PatchProductListingSearchData` now documents the null rules `PATCH /v1/me/search-filters/{userSearchFilterId}` has always enforced. `language`, `currency`, `productQuery` and `listingSourceId` are no longer marked `nullable`; `null` for them (and for `excludeListingSourceId`) returns `400 BAD_BODY_VALUE`. Send `[]` to remove a `listingSourceId` or `excludeListingSourceId` restriction. `auctionId` is now marked `nullable`, since `null` clears it. Generated clients change their types accordingly.

## 2026-11-20 — Bounded Shopify trigger time (#3080)

- **Behavior change:** `POST /v1/webhooks/shopify` rejects a forwarded delivery for a shop with a Shopify ListingSource whose `X-Shopify-Triggered-At` is more than five minutes in the future or more than six hours old with `400 BAD_HEADER_VALUE` and `source.field` `X-Shopify-Triggered-At`. The HMAC covers only the body, so the header is unauthenticated; the bound keeps a replayed body from ordering an observation, such as a removal, at a time Shopify would never send. A trigger time that is not RFC 3339 now also returns `400 BAD_HEADER_VALUE` instead of `BAD_BODY_VALUE`. Shopify's own deliveries and retries fall inside the bound.

## 2026-11-18 — Request-rate limits in the API (#3027)

- **Behavior change:** the API now enforces the request-rate limits that API Gateway's throttles enforced. When a limit is exhausted, every operation, and `POST /v1/address-suggestions` with its own lower limit, returns `429 REQUEST_RATE_LIMITED` with `Retry-After: 1` and the usual problem body, instead of the gateway's `{"message":"Too Many Requests"}`. Clients should back off and retry. Only `GET /v1/health` is not limited.

## 2026-11-17 — Shopify webhooks over HTTPS (#3024)

- **New endpoint:** `POST /v1/webhooks/shopify` (`postShopifyWebhook`, tag `ProductListings`) receives the Shopify app's `product_listings/add`, `product_listings/update` and `product_listings/remove` webhooks directly, replacing delivery through the Amazon EventBridge partner source. It needs no Aura bearer; `X-Shopify-Hmac-Sha256` must be the base64 HMAC-SHA256 of the exact body bytes with the app's client secret, and the previous secret is accepted during rotation. The body is limited to 1 MiB.
- **Responses:** `200` once the mapped ingestion command's admission is confirmed, and for other topics (including `products/*`) or shops without a Shopify ListingSource, which have no effect. `401 BAD_HEADER_VALUE` for a missing or wrong signature; `400 BAD_HEADER_VALUE` or `BAD_BODY_VALUE` for a malformed delivery, now including a product that cannot be mapped; `413 BAD_BODY_VALUE` above 1 MiB; `503 PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE` when admission is unconfirmed, which Shopify retries. `X-Shopify-Webhook-Id` is required for forwarded topics.

## 2026-11-17 — Signed Stripe subscription webhook (#3023)

- **Webhook:** new anonymous `POST /v1/webhooks/stripe` (`postStripeSubscriptionWebhook`, tag `Billing`) receives Stripe's `customer.subscription.created`, `customer.subscription.updated` and `customer.subscription.deleted` events and reconciles the user's tier from a fresh Stripe read before answering. It replaces delivery through the AWS EventBridge partner bus. No Aura bearer is accepted or needed: `Stripe-Signature` must carry a timestamp within five minutes and a `v1` HMAC-SHA256 signature over `{t}.{raw body}` made with the endpoint signing secret; any of several `v1` signatures may match, so secret rotation works. The body is limited to 256 KiB and processing to 20 seconds.
- **Responses:** `204` when the reconciliation committed, the event ID was already reconciled with the same type, subscription and customer, or the event has another type. An invalid signature returns `401 STRIPE_WEBHOOK_UNAUTHORIZED`; a malformed event, an event rendered with an API version other than `2026-10-28.endive`, or a reused event ID with different content returns `400 STRIPE_WEBHOOK_INVALID_BODY`; an oversized body returns `413 STRIPE_WEBHOOK_PAYLOAD_TOO_LARGE`. Temporary Stripe or database failures, uncertain commits, concurrent reconciliation, an unknown user and an exceeded budget return `503 STRIPE_WEBHOOK_TEMPORARILY_UNAVAILABLE`; broken invariants such as an unmapped product, invalid stored state or a customer bound to another user return `500 STRIPE_WEBHOOK_INTERNAL_ERROR`. Stripe retries every non-2xx answer. Responses are `no-store`.

## 2026-11-16 — Anonymous illegal-content notices and submitter role `OTHER` (#3011)

- **Anonymous reports:** `POST /v1/content-notices` (`submitContentNotice`) no longer requires `name` and `email` when `submitterRole` is `ILLEGAL_CONTENT_REPORTER`; either or both may be omitted or `null` (DSA Recital 50 and Art. 16(2)(c)). A present value is validated as before. `language` stays required. `PROVIDER`, `RIGHTS_HOLDER` and `OTHER` must still give both: a missing or `null` value now returns `400 CONTENT_NOTICE_CONTACT_REQUIRED` with `source.field` `/name` or `/email` instead of `400 BAD_BODY_VALUE`.
- **New role:** `submitterRole` accepts `OTHER` for anyone who is neither provider, rights holder nor reporter of illegal content, for example a visitor reporting incorrect information. It accepts every `reasonCategory` except `PROVIDER_OPT_OUT`, which returns `400 CONTENT_NOTICE_PROVIDER_OPT_OUT_REQUIRES_PROVIDER`. The admin list filter `submitterRole` accepts `OTHER` too.
- **Receipt:** a notice without `email` gets no receipt email (and cannot be told the decision); every other stored notice still gets exactly one.
- **Submission limits:** a notice without `email` is limited per target, among the other notices without an email about the same ProductListing or ListingSource: an identical resubmission within 24 hours stores nothing and returns the same `202`, and once 10 are stored a further one returns `429 CONTENT_NOTICE_RATE_LIMITED` with `Retry-After` of the full 24 hours, which does not reveal when others reported the target. No IP address is stored. Limits for notices with an email address are unchanged; the `429` detail text now covers both cases.
- **Admin reads:** `submitterName` and `submitterEmail` in `GET /v1/admin/content-notices` and `name` and `email` in the `submitter` of `GET /v1/admin/content-notices/{contentNoticeId}` are no longer required: each is omitted when the notifier gave none. A notice without both is anonymous; without an email the notifier cannot be answered and there is no receipt. `receipt` in the detail is now omitted instead of `null` when no receipt was enqueued, and is no longer required.

## 2026-11-16 — Address suggestions

- **Suggestions:** new `POST /v1/address-suggestions` (`suggestAddresses`, tag `Users`) returns up to five search-as-you-type address suggestions, worldwide, for a body of exactly `query` (3 to 200 characters after trimming) and `language`. Each suggestion has a `placeId`, a display `label` and a `kind` (`ADDRESS`, `STREET`, `LOCALITY`, `POSTAL_CODE`, `REGION` or `OTHER`); the response carries an `attribution` to show with them. Only signed-in people may call it: delegated credentials get `403` and it is not an MCP tool. Responses are `no-store`, and suggestions are never stored.
- **Limits:** each person may request suggestions 60 times per minute and 600 times per UTC day; a further request returns `429 ADDRESS_SUGGESTIONS_RATE_LIMITED` with `Retry-After` and is not counted. Provider outages return `503 ADDRESS_SUGGESTIONS_UNAVAILABLE`; clients fall back to typing the address.
- **Picked places:** `POST`/`PUT /v1/me/addresses` and Party-location create (`POST /v1/parties/{party_id}/locations`) and correction (`PATCH /v1/parties/{party_id}/locations/{location_id}`) accept an optional `placeId` from a suggestion. The picked place is located exactly instead of searched for, so other places sharing the text no longer make it `AMBIGUOUS`; a pick that contradicts the submitted country, postal code or, when the provider derives one, subdivision still is. A building-level pick supplies a point. A `placeId` different from the current pick advances `inputRevision` even when the address text is unchanged; re-sending the current pick changes nothing. Without one, the pick is kept until the address changes (for Party locations also the position or evidence), after which the address is located from its text as before. A `placeId` the provider no longer knows falls back to that text search. An invalid `placeId` returns `400 BAD_BODY_VALUE`. The MCP address tools are unchanged.

## 2026-11-16 — Estimated ProductListing counts in the admin overview

- **Behavior change:** `GET /v1/admin/overview` estimates `productListings` from PostgreSQL planner statistics once the catalogue holds an estimated 100,000 ProductListings or more, instead of counting every listing on each request. `total` follows inserts and deletes within about a minute; `byLifecycle`, `activeAvailability` and `activeWithoutAvailability` reflect the latest table analysis, can trail recent changes and differ by a few percent. An availability that is rare in the analyzed sample can read `0`, and its listings are then counted in `activeWithoutAvailability`. The parts still add up to `total` and `byLifecycle.active`. While a large catalogue has no statistics yet, for example right after a database upgrade, the overview returns `503 ADMIN_OVERVIEW_TEMPORARILY_UNAVAILABLE` until the table is analyzed. Smaller catalogues and every other counter stay exact. The response shape is unchanged and `schemaVersion` stays `1`.

## 2026-11-15 — Ultimate saved searches are capped at 20 active (#2981)

- **Behavior change:** the `ULTIMATE` tier allows up to 20 active saved searches instead of an unlimited number, counted across all active filters whether or not they use an enhanced description. As for `FREE` and `PRO`, creating a search filter or reactivating one (`PATCH` with `state` `ACTIVE`) while the account already has 20 active returns `422 SEARCH_FILTER_QUOTA_EXCEEDED`. Inactive filters do not count. Request and response shapes are unchanged.
- The `ULTIMATE` descriptions in `UserTierData` and in the search-filter create and update endpoints now state the cap, and the 422 examples show the message the API actually returns.

## 2026-11-14 — Content notices (#2934)

- **Submission:** new `POST /v1/content-notices` (`submitContentNotice`, tag `ContentNotices`) lets anyone, with or without an account, ask Aura Historia to review one ProductListing or a ListingSource with all of its listings: a provider's opt-out, a rights infringement, illegal content, incorrect information or another reason. The body names the target, the submitter role, the reason category, an explanation (optional only for `PROVIDER_OPT_OUT`), up to ten additional URLs, the notifier's name, email and language, and `goodFaithConfirmed: true`. It is limited to 64 KiB and rejects unknown fields. The email must be ASCII before the `@`; an international domain is accepted and stored in its punycode form. An optional bearer credential is accepted, but an invalid one returns `401`; the caller's identity is not stored. A notice removes nothing by itself.
- **Responses:** a stored notice returns an empty `202 Accepted`. Rejected fields return `400` with a JSON pointer in `source.field` and one of `CONTENT_NOTICE_INVALID_FIELD`, `CONTENT_NOTICE_EXPLANATION_REQUIRED`, `CONTENT_NOTICE_PROVIDER_OPT_OUT_REQUIRES_PROVIDER` or `CONTENT_NOTICE_GOOD_FAITH_NOT_CONFIRMED`; an unknown or withdrawn listing or an unknown source returns `404 CONTENT_NOTICE_TARGET_NOT_FOUND`. Every response is `Cache-Control: no-store`.
- **Submission limits:** per email address, compared case-insensitively, within the 24 hours before each submission. An identical resubmission (same target, role, category, explanation, additional URLs, name, email and language) stores nothing and returns the same `202`, so retrying after a `503`, a lost response or a double click is safe. Once 10 notices from an address are stored, a further notice returns `429 Too Many Requests` with `CONTENT_NOTICE_RATE_LIMITED` and `Retry-After` in whole seconds until the address can submit again; identical resubmissions do not count. CORS now exposes `Retry-After` to browsers.
- **Receipt email:** every stored notice gets exactly one receipt email to the submitted `email`, sent asynchronously after the `202`, in the submitted `language` when it is `de`, `en`, `es`, `fr` or `it` and in English otherwise. It names the receipt time (UTC), a reference (the notice ID), the provider, what the notice covers and the reason category, and repeats nothing the submitter typed. An identical resubmission and a `429` send none. If the receipt cannot be enqueued, the notice is not stored and the request returns `503`.
- **Admin list:** new `GET /v1/admin/content-notices` (`adminSearchContentNotices`) lists notices newest first, with filters `targetType`, `listingSourceId` (notices about the source and about its listings), `productListingId`, `reasonCategory`, `submitterRole` and `created[min]`/`created[max]`, and none on personal data. Keyset pagination with `size` (1–100, default 21), `sort=created` with `order=asc|desc` (both or neither) and an opaque `searchAfter` cursor bound to the filters and sort; there is no `total`.
- **Admin detail:** new `GET /v1/admin/content-notices/{contentNoticeId}` (`adminGetContentNotice`) returns the submitted content, `created`, `updated`, `version`, the target, `targetSnapshot` (the target at submission, never changed), `currentTarget` (read live: whether the ListingSource still exists with its current name, `slugId`, `ingestionMethods` and `partner` status, and for listings whether the ProductListing still exists and its `lifecycle`) and the nullable `receipt` (`status` `PENDING`, `PROCESSING`, `DELIVERED` or `FAILED`, `attempts` and, once delivered, `deliveredAt`). A malformed ID returns `400 INVALID_OBJECT_ID`, an unknown one `404 CONTENT_NOTICE_NOT_FOUND`.
- **Access:** both admin reads require the `ADMIN` role and, for delegated access tokens, the new scope `content-notices:read`, which personal access tokens and registered OAuth clients can request. Their responses, including errors, send `Cache-Control: no-store`.
- **Admin overview:** `GET /v1/admin/overview` returns a new required `contentNotices` object next to `partnershipApplications`: `total` and `byState.submitted`. It uses the overview's existing `admin-overview:read` scope; `content-notices:read` is not needed. `schemaVersion` stays `1`.

## 2026-11-14 — Single-location dealer inventory (#2960)

- Listings of a dealer with exactly one active location now carry public `geography` (basis `SOURCE_DEFAULT_DERIVED`) and match geographic search and saved-search geography filters. Previously only dealers with first-party inventory evidence did, which left most listings without geography.
- Protected location-default reads (`GET /v1/listing-sources/{id}/location-default` and its admin variant) can return `advertisedInventory.reference` `aura-historia:policy/single-location-dealer-inventory/v1` for these dealers. The request and response schemas are unchanged, and the API still never derives inventory from business, legal or correspondence evidence.

## 2026-11-14 — Filter admin ListingSource search by country

- `GET /v1/admin/listing-sources` accepts an optional `country` query parameter, an uppercase ISO 3166-1 alpha-2 code such as `DE`. It returns only ListingSources located in that country: the source's selected location default is active, has associated-business or advertised-inventory evidence, and its submitted country, otherwise its accepted geocoded country, matches. Sources without such a location never match. Lowercase, alpha-3 and unknown codes return `400 BAD_QUERY_PARAMETER_VALUE`. It combines with every other filter, and a `searchAfter` cursor is bound to it like the other filters. Response shapes are unchanged.

## 2026-11-14 — Overview `countries` counts where sources are located (#2957)

- `countries` in `GET /v1/overview` and the MCP tool `getPublicOverview` now counts the distinct countries where the counted listings' ListingSources are located: the country of the listing's effective advertised-inventory geography when it has one, otherwise the country of the source's associated business. It previously counted advertised-inventory countries only, which excluded business-only sources and understated the figure. It describes sources, not where an object is held; shipping destinations still do not count. The field name and type are unchanged, so clients need no change, but the value is usually higher. The stored figure changes with the next scheduled calculation after deployment.

## 2026-11-13 — Affiliate disclosure on provider links (#2929)

- **Breaking change:** every `viewUrl` is replaced by a `viewLink` object with the same link in `url` and a new `affiliate` flag. `affiliate` is `true` when the link is an affiliate link, which can earn Aura Historia a commission when people follow it; clients should disclose it as such and mark it `rel="sponsored"`. It is `false` for links that carry only Aura Historia's tracking parameters and for links to Aura Historia itself, such as listings redacted as hidden. The provider's untagged `url` next to it is unchanged.
- REST: this applies to `ProductListingSummaryData`, `ProductListingDetailsData` and `ProductListingCollectionDetailsData` (product-listing search, detail, similar listings, watchlist, saved-search preview and matches, auction catalogue), to the watchlist and saved-search notification payloads (`GET /v1/me/notifications`), to `PublicListingSourceData` (`GET /v1/listing-sources`, `GET /v1/listing-sources/by-slug/{listingSourceSlugId}` and the `listingSources` of saved search filters) and to `PublicAuctionData` (`GET /v1/auctions/{auctionId}`). Where `viewUrl` was optional, `viewLink` is present exactly when `viewUrl` was.
- MCP: every tool that returned `viewUrl` returns `viewLink` instead, and the link statement appended to those tools' descriptions now names `viewLink.url` and `viewLink.affiliate`. The `catalogue-search` agent skill asks agents to say when a link is an affiliate link.
- Notification payloads take `affiliate` from the link stored with the notification, so notifications created before this change report it correctly too.
- The watchlist price and availability e-mails and the search-filter match e-mail no longer link to the provider's site: the "View on merchant site" button is removed, so every link in them leads to Aura Historia.

## 2026-11-13 — Partner status on notifications and in e-mails (#2928)

- `WatchlistNotificationPayloadData` and `SearchFilterNotificationPayloadData` (`GET /v1/me/notifications` and the MCP tool `listNotifications`) have a new required `listingSourcePartner`. It means the same as `operator.partner` on listing sources: `true` while the ListingSource's operator holds an active Partnership. It is read with each notification, not stored with it, so older notifications show the current status and it turns `false` once the Partnership ends. Partnership application payloads are unchanged.
- The watchlist price and availability e-mails, the search-filter match e-mail and the saved-search digest add a text tag after the provider name when the provider is a partner at send time: "✓ PARTNER" (`de`, `en`, `it`), "✓ PARTENAIRE" (`fr`), "✓ SOCIO" (`es`). Non-partners get no tag.

## 2026-11-13 — Listing descriptions are no longer returned (#2930)

- **Breaking change:** no response returns a ProductListing's description any more. `description` is removed from `ProductListingDetailsData` (`GET /v1/product-listings/{productListingId}`, `GET /v1/product-listings/by-slug/{productListingTitleSlugId}`, `PATCH /v1/me/watchlist/{productListingId}`), `ProductListingCollectionDetailsData` (`GET /v1/me/watchlist`, `GET /v1/me/search-filters/{userSearchFilterId}/matches`, `GET /v1/auctions/{auctionId}/product-listings`) and `AdminProductListingDetails` (the admin and partner management detail reads), and from the MCP tools that return them: `getProductListing`, `getProductListingByTitleSlug`, `patchWatchlistProduct`, `getWatchlistProductListings`, `listSearchFilterMatches` and `getAuctionCatalogue`.
- Product-listing history (`GET /v1/product-listings/{productListingId}/history`, MCP `getProductListingHistory`): `PRODUCT_LISTING_DISCOVERED` payloads no longer carry `description`, and `DESCRIPTION_CHANGED` changes no longer carry `previous` or `current`. The entry still marks that the description changed, at the same position in `changes`.
- The `language` query parameter of listing detail and collection reads now selects only the title translation.
- Requests are unchanged: partner and admin writes still accept `description`, and it still informs search-filter matching, content assessment and embeddings.

## 2026-11-13 — MCP server instructions no longer direct which link to share

- The `instructions` that the MCP server returns from `initialize` and `server/discover` no longer ask agents to share a result's `viewUrl` unchanged. They now say only that Aura Historia is a discovery service, not a seller, and that people should confirm price and availability with the provider. The tool and field descriptions are unchanged and still state that `viewUrl` is the referral-tagged link meant to be shared and `url` the provider's untagged address. No tool, argument or result changed.

## 2026-11-13 — Partner status on listings, sources and parties

- Every payload that presents a ListingSource now states whether its operator Party is an Aura Historia partner. `operator.partner` is `true` while the Party has an active Partnership and `false` otherwise, including after a Partnership is dissolved. It is unrelated to the `PARTNER_API` ingestion method and to referral configuration.
- `ProductListingSourceData` (the `source` of every ProductListing summary, detail and collection item, including watchlist, saved-search matches, auction catalogues and the admin and partner management directories) has a new required `operator` with `name` and `partner`. The MCP product-listing tools return it as well.
- `PublicListingSourceOperatorData` (public ListingSource search, by-slug lookup and the `listingSources` cards of saved search filters, REST and MCP) has a new required `partner`.
- `PublicAuctionSourceData` (`listingSource` of the public auction directory and detail, REST and MCP) has a new required `operator` with `name` and `partner`.
- `PublicPartyLocationData` (`GET /v1/party-locations`) has a new required `partyPartner`.
- Administrators: `OperatorPartyData` (admin ListingSource detail and search), `PartyData` and `PartySummaryData` (admin Party create, detail, update and search) have a new required `partner` and an optional `partnershipId`, present exactly when `partner` is `true`.
- Partner status is read from current Partnership state. Approving or dissolving a Partnership is reflected once the shared response caches expire. Request shapes are unchanged.

## 2026-11-12 — One image per listing in collection reads

- **Breaking change:** product-listing collection items no longer carry the `images` array. They carry an optional `image`: the listing's first image, with the same viewer-specific redaction (`url` omitted when the image is hidden from the viewer), and omitted when the listing has no images. This applies to `ProductListingSummaryData` (`GET /v1/product-listings`, `GET /v1/product-listings/{productListingId}/similar` and `POST /v1/me/search-filters/preview`) and `ProductListingCollectionDetailsData` (`GET /v1/me/watchlist`, `GET /v1/me/search-filters/{userSearchFilterId}/matches` and `GET /v1/auctions/{auctionId}/product-listings`), and to the MCP tools that return them: `simpleSearchProductListings`, `getSimilarProductListings`, `getWatchlistProductListings`, `listSearchFilterMatches` and `getAuctionCatalogue`.
- Single-listing reads (`GET /v1/product-listings/{productListingId}`, `GET /v1/product-listings/by-slug/{productListingTitleSlugId}`, `PATCH /v1/me/watchlist/{productListingId}` and the MCP tools `getProductListing`, `getProductListingByTitleSlug` and `patchWatchlistProduct`) still return every image in `images`.

## 2026-11-11 — Provider names on search filters (#2902)

- `UserSearchFilterData` has a new required, read-only `listingSources`: the `PublicListingSourceData` cards of every ListingSource that `search.listingSourceId` or `search.excludeListingSourceId` references, one per ID, ordered by `listingSourceId`, so clients can show provider names without further requests. An ID whose source no longer exists stays in `search` but has no card; the list is empty when the filter references no sources. It is returned by `GET /v1/me/search-filters`, `GET /v1/me/search-filters/{userSearchFilterId}`, `POST /v1/me/search-filters` and `PATCH /v1/me/search-filters/{userSearchFilterId}`, and by the MCP tools `getUserSearchFilters`, `getUserSearchFilter`, `createUserSearchFilter` and `updateUserSearchFilter`, whose descriptions now carry the `viewUrl` guidance. Request bodies are unchanged; the field cannot be set.
- These operations never return incomplete cards. If the provider lookup is temporarily unavailable they fail with `503 SEARCH_FILTER_TEMPORARILY_UNAVAILABLE`; if a referenced provider's stored data is invalid they fail with `500 SEARCH_FILTER_INTERNAL_ERROR`. A create or update that fails this way has not been saved.
- `PATCH /v1/me/search-filters/{userSearchFilterId}` and `updateUserSearchFilter` can now return `409 CONFLICT` for a patch that does not touch `search` when another write changed the filter's ListingSource IDs at the same time. Re-read the filter and retry, as for other concurrent changes.
- The OpenAPI document now lists the `503 SEARCH_FILTER_TEMPORARILY_UNAVAILABLE` these search-filter operations already returned: list, create, get, update and delete a filter, and update match feedback. Behaviour is unchanged.

## 2026-11-11 — Saved-search matching classifies an English translation of the intent (#2904)

- Scheduled saved-search matching and `POST /v1/me/search-filters/preview` now classify candidates against an English translation of `productQuery` and `enhancedSearchDescription`, with the listing's English title (its original title when none exists yet) and its original description. The classifier enforces English intent more reliably, so intent written in other languages produces fewer unwanted matches. The source language is detected from the text, not from `language`.
- Search filters, previews, MCP saved-search tools, match notifications and digests keep, return and edit the text exactly as written. Request and response shapes are unchanged.
- Saving a filter never fails because translation fails: the filter is saved and matched with the text as written until a later scheduled run translates it. Existing filters are translated over the following scheduled runs.

## 2026-11-11 — Provider link guidance for agents

- `viewUrl` and its paired `url` now carry descriptions in the OpenAPI document and the MCP output schemas: `viewUrl` is the referral-tagged link meant to be shared, `url` the provider's untagged address. Every MCP tool whose result contains a `viewUrl` states this in its description, the MCP server returns `instructions` asking agents to share `viewUrl` unchanged, and the `catalogue-search` agent skill says the same. Values and fields are unchanged.

## 2026-11-11 — `expires_in` rounds up

- `POST /v1/oauth/token` now rounds `expires_in` up to the next whole second. A metadata document client's one-hour access token reports `3600` instead of `3599`, so clients that require a lifetime of at least one hour, such as Muse, accept it. The token's actual lifetime is unchanged.

## 2026-11-10 — Client metadata documents may declare `private_key_jwt` and list `none`

- A client metadata document that declares `token_endpoint_auth_method: private_key_jwt` is now accepted when its `token_endpoint_auth_methods_supported` also lists `none`, as the document ChatGPT publishes does. Aura authenticates such a client by `client_id` and its PKCE verifier alone and ignores any client assertion, like every other metadata document client. Documents that declare `none` are unaffected, and a `private_key_jwt` document that does not list `none` is still rejected as an invalid client.

## 2026-11-10 — Muse domain verification on the MCP host

- The production MCP host serves `GET /.well-known/muse-challenge/<token>` for the Muse connector portal's domain verification: `muse-challenge=<token>` as plain text for the configured token, `404` for any other path below `/.well-known/muse-challenge/`.

## 2026-11-10 — MCP tool catalogue fixes before directory submission

- **Breaking change (MCP):** the tool `discoverPartyLocations` is removed. Public seller-location discovery stays available on `GET /v1/party-locations`. The tool catalogue now lists 37 tools.
- The MCP tool `getSimilarProductListings` takes an optional `size`, the number of neighbours to return: default 20, as before, and clamped to 1 through 50. `GET /v1/product-listings/{productListingId}/similar` is unchanged.
- Every argument of the MCP tools now has a description. Tools that accept or return prices state that amounts are integers in the currency's minor unit (EUR `119199` = €1,191.99; JPY whole units), and `enhancedSearchDescription` states that it only works together with `productQuery`. No argument or result changed.
- MCP tool errors say more. `NOT_FOUND` and `CONFLICT` results carry a second text block naming the resource and a next step (for example "Listing is already on the watchlist."); the first block is still the bare code. Invalid arguments (`-32602`) now give the reason and, where known, the argument, without repeating the value you sent: "Invalid tool arguments: productListingId: malformed object ID".
- **Breaking change:** `GET` and `PATCH /v1/me/account` and the MCP tools `getUserAccount` and `updateUserAccount` no longer return `stripeCustomerId`; the account response is one shared shape. Administrator endpoints still return it. Clients that read the field from `OwnUserAccountData` must stop; billing itself is unaffected.

## 2026-11-10 — One approval for every MCP tool

- The `WWW-Authenticate` challenge of a protected MCP call (`401`, and `403` with `error="insufficient_scope"`) now names all eight ordinary-user scopes in `scope`, not only the scopes the called tool needs. A client that follows the challenge, such as Claude, asks the user once instead of once per tool family. Each tool still requires its own scopes, and a token that lacks them still receives `403`.
- A fixed registered client that requests what the challenge names needs the full ordinary-user vocabulary in its scope ceiling; a request above the ceiling returns `invalid_scope`. Metadata document clients are unaffected.

## 2026-11-09 — Search-filter match previews (#2849)

- New `POST /v1/me/search-filters/preview` takes `{ "search": ... }` with the same criteria as `POST /v1/me/search-filters` and returns `{ "items": [...], "candidateLimitReached": boolean }` without saving anything. Items have the `GET /v1/product-listings` item shape, at most four, most relevant first, with no paging. It requires `search-filters:write` and applies the same tier field restrictions as creating a filter.
- Matches are decided as scheduled matching decides them, with the same classifier, acceptance threshold and tier evidence, but over the whole catalogue. Use this instead of `GET /v1/product-listings` to show what a filter would match: plain search results include listings the classifier would reject.
- The preview classifies at most sixteen candidates and stops at four matches; `candidateLimitReached` is `true` when it stopped before finding four. If the classifier cannot decide a candidate after retrying, the request fails with `503 SEARCH_FILTER_TEMPORARILY_UNAVAILABLE` rather than returning an inaccurate preview, or with `500 SEARCH_FILTER_INTERNAL_ERROR` when the classifier rejects the deployment's configuration.

## 2026-11-09 — Sender names on emails (#2846)

- Notification and newsletter-confirmation emails now show a sender name that says why they were sent, in the pattern `<Reason> | Aura Historia`: `Watchlist Notification | Aura Historia` (price and availability changes), `Search Filter Notification | Aura Historia`, `Saved Search Digest | Aura Historia`, `Partnership Application | Aura Historia` (approval and rejection) and `Newsletter | Aura Historia` (newsletter confirmation). Sender addresses are unchanged.
- The names are English whatever the language of the email, so inbox rules keep matching when a user changes their language.

## 2026-11-09 — Korean, Greek, Hebrew, Thai and Hindi catalogue languages, Traditional Chinese tags (#2842)

- `LanguageData` accepts and returns `ko`, `el`, `he`, `th` and `hi`. Listings whose title or description is in one of these languages are no longer rejected as an unknown language: they are stored and searchable in their original language and return that `language` in `original` listing text. Clients that validate `language` against a closed list must accept the new values.
- Like `zh`, `ja` and `ar`, they are source-only languages: a user can set one as their profile language, but the backend never translates into them, and notifications for such a profile are sent in English. A new account whose sign-up locale is one of them (for example `ko-KR`) starts with that profile language instead of none.
- Input also accepts the locale tags `ko-KR`, `el-GR`, `he-IL`, `th-TH`, `hi-IN` and, for Traditional Chinese, `zh-TW`, `zh-Hant` and `zh-HK`. They resolve to `ko`, `el`, `he`, `th`, `hi` and `zh`; responses always return the canonical code. `zh` now covers Simplified and Traditional Chinese.

## 2026-11-08 — `viewUrl` on public ListingSources (#2827)

- `GET /v1/listing-sources` items and `GET /v1/listing-sources/by-slug/{listingSourceSlugId}` carry `viewUrl` next to `url`, and the MCP tools `searchPublicListingSources` and `getPublicListingSourceBySlug` return it too. It is the link to send visitors to, derived from `url` like a ProductListing's `viewUrl`: the source's affiliate link when it has a referral configuration, otherwise `url` with Aura's `utm_source=aura_historia` and `utm_medium=referral` parameters, unless `url` already carries a `utm_source`. It is present exactly when `url` is; `url` stays the source's own address. The referral configuration itself is still not exposed.

## 2026-11-08 — Nudity is sensitive content (#2830)

- Listing text assessment also flags nudity, erotica and pornography, in all catalogue languages, as `contentPolicy` `{ "decision": "REQUIRES_CONSENT", "category": "NUDITY" }`. Like `NAZI_GERMANY` listings, their image URLs are omitted unless the viewer's `showUnassessedOrSensitiveContent` is `true`. This applies to REST and MCP listing, watchlist, search-filter match and notification responses and to notification emails.
- Text that matches several categories keeps `NAZI_GERMANY`.
- A listing is assessed when its title or description is discovered or changes; listings assessed before this change keep their decision until then.

## 2026-11-08 — Hidden listings link to the website's pricing section (#2824)

- Listings redacted as hidden now carry `url` and `viewUrl` `https://aura-historia.com/#pricing` instead of `https://aura-historia.com/pricing`, a path the website does not serve. The website redirects the unlocalized path to the viewer's language. This applies to REST and MCP listing responses alike.

## 2026-11-07 — The website's WebMCP client metadata document (#2818)

- Added `GET` and `HEAD /v1/site-discovery/oauth/webmcp-client.json` (`application/json`): the OAuth Client ID Metadata Document of the website's own WebMCP client, which the webapp publishes at `/oauth/webmcp-client.json`. Its `client_id` is that website URL (`https://aura-historia.com/oauth/webmcp-client.json`, on stage `https://stage.aura-historia.com/oauth/webmcp-client.json`). It declares a public client with the `authorization_code` and `refresh_token` grants and the callback `/api/oauth/webmcp/callback` on the website; stage also lists `http://localhost/api/oauth/webmcp/callback` for local development. Like the other website documents, responses allow any origin and anonymous ones are shared at the edge for 300 seconds. The website signs in like any other metadata document client, with no extra privileges. See [OAuth](oauth.md#the-websites-webmcp-client).

## 2026-11-07 — MCP tool snapshot for the website's WebMCP (#2817)

- Added [`mcp-tools.json`](mcp-tools.json): exactly the `tools` array that an anonymous MCP `tools/list` returns under revision `2026-07-28`, including protected tools and their `_meta` access and required scopes. It is the same for production and stage. The website registers its WebMCP tools from it instead of calling `tools/list`. Renaming or removing a tool breaks the website's calls to it until the webapp syncs this file again; such changes are recorded here. See [MCP](mcp.md#tool-snapshot).

## 2026-11-06 — Website discovery documents for agents (#2805)

- Added `GET` and `HEAD` for the documents that describe the website to agents, which the webapp publishes on `aura-historia.com`. Responses allow any origin, and anonymous ones are shared at the edge for 300 seconds. See [agent discovery](agent-discovery.md#website-documents).
  - `/v1/site-discovery/ai-catalog.json` (`application/ai-catalog+json`): an AI catalog with entries for the MCP server, the REST API and the agent skills index.
  - `/v1/site-discovery/poppy.json` (`application/json`): a Personal Agent Protocol `0.1` declaration of the website alone (`web: {}`).
  - `/v1/site-discovery/agent-skills/index.json` (`application/json`): an Agent Skills Discovery v0.2.0 index with the `sha256:` digest of each skill.
  - `/v1/site-discovery/agent-skills/{skillName}/SKILL.md` (`text/markdown`): the skills `catalogue-search`, `connect-account` and `partner-listing-batches`; any other name returns `404`.
  - `/v1/site-discovery/auth.md` (`text/markdown`): how agents authenticate, from anonymous access to signing a user in and personal access tokens.

## 2026-11-06 — Agent connections, refresh tokens and client identity in the access-token listing (#2802)

- Each user's grants to a metadata document client form one connection: the union of the scopes the user approved, its access tokens and its refresh tokens. Approving a step-up request adds the newly approved scopes to the connection.
- `POST /v1/oauth/token` accepts `grant_type=refresh_token` from metadata document clients, with `refresh_token`, `client_id` and no secret, and optionally `scope` (a subset of the sign-in's scopes) and `resource` (the sign-in's resource). Every use returns a new `refresh_token`; the old one stops working at once. Presenting a refresh token that was replaced more than 10 seconds earlier revokes its sign-in's refresh tokens and all access tokens of the connection; within 10 seconds it only fails, so a concurrent refresh with the same token loses without revoking anything. Refresh tokens end after 30 days unused and 90 days after sign-in. An unusable refresh token, whatever the reason, returns `400 invalid_grant`; a scope beyond the sign-in's returns `invalid_scope`, another resource `invalid_target`, and a registered client `400 unauthorized_client`. A connection keeps at most five refresh-token families, one per sign-in; a further sign-in ends the least recently used. See [OAuth](oauth.md#refresh-tokens).
- The code exchange returns a `refresh_token` to a metadata document client when its document lists `refresh_token` in `grant_types` or the authorization request's `scope` included `offline_access`. A registered client requesting `offline_access` receives `invalid_scope`. While metadata document clients are enabled, discovery adds `refresh_token` to `grant_types_supported` and `offline_access` to `scopes_supported`.
- `POST /v1/oauth/revoke` accepts metadata document clients identified by `client_id` without a secret, for their own access and refresh tokens. Revoking a refresh token ends the whole connection.
- **Breaking change:** `origin` in `/v1/me/access-tokens`, `/v1/me/access-tokens/{accessTokenId}`, the `PATCH /v1/me/access-tokens` response and `/v1/admin/users/{userId}/access-tokens` is one of the stable values `User`, `OAuth` and `OAuthMetadataDocument`, instead of the debug rendering of OAuth origins. `User` is unchanged.
- **Breaking change:** `GET /v1/me/access-tokens` and `GET /v1/admin/users/{userId}/access-tokens` list one entry per metadata document client connection instead of its rotating access tokens. A connection entry carries `connectionId` instead of `accessTokenId`, the client's name as `name`, the connection's scopes, `created` and `lastUsed`, and no `expires`. OAuth entries carry `client` with `clientId`, `name`, `kind` (`REGISTERED` or `METADATA_DOCUMENT`) and `host`. The admin `searchAfter` cursor accepts a connection ID in place of the AccessToken ID.
- `POST /v1/admin/oauth-clients` and `PATCH /v1/admin/oauth-clients/{clientId}` reject a `client_uri` that is not an HTTP(S) URL with a host with `400 OAUTH_INVALID_CLIENT_METADATA`, because listings identify a registered client by that host.
- `DELETE /v1/admin/users/{userId}/access-tokens` also ends the user's connections, so their refresh tokens cannot mint new access tokens, and withdraws approvals no client has exchanged yet.
- Added `DELETE /v1/me/access-tokens?clientId=…`: revokes all of the user's credentials for one OAuth client, its connection for a metadata document client or all of its access tokens for a registered client, withdraws the client's approvals not yet exchanged, and returns `204` also when nothing was connected. It requires a Cognito access JWT; Aura Historia access tokens receive `403 FORBIDDEN`.

## 2026-11-06 — Agent discovery documents (#2804)

- Added `GET /.well-known/oauth-protected-resource`: public RFC 9728 metadata for the shared Aura default resource (`https://api.aura-historia.com`, on stage `https://api.stage.aura-historia.com`) with the issuer, header bearer tokens and the ordinary-user scopes. Responses are `no-store`.
- A `401 INVALID_CREDENTIALS` for a missing or invalid bearer on a route that accepts Aura access tokens now carries `WWW-Authenticate: Bearer resource_metadata="{issuer}/.well-known/oauth-protected-resource"`, followed by `error="invalid_token"` when the presented bearer is malformed, invalid, expired or revoked, and CORS exposes `WWW-Authenticate`. OAuth protocol, consent and OAuth client administration routes are unchanged.
- Added `GET` and `HEAD /.well-known/api-catalog`: an RFC 9727 API catalog (`application/linkset+json; profile="https://www.rfc-editor.org/info/rfc9727"`) that lists the REST API and the MCP server with their descriptions, documentation and status probes, and a `Link` header with the `api-catalog` relation. Anonymous responses are shared at the edge for 300 seconds.
- The MCP host's protected-resource metadata (`/.well-known/oauth-protected-resource` and `/.well-known/oauth-protected-resource/v1`) lists the eight ordinary-user scopes in `scopes_supported`, like the REST metadata, instead of only `users:read`. Clients that sign in without a scope challenge request them all in one approval.
- The MCP host serves its Server Card at `GET`/`HEAD /.well-known/mcp/server-card.json` (`application/mcp-server-card+json`). Its title, version, website and icons are the `serverInfo` that `initialize` and `server/discover` report; its name is the reverse-DNS `com.aura-historia/mcp` the card format requires, while `serverInfo.name` stays `aura-historia-mcp`. See [agent discovery](agent-discovery.md).

## 2026-11-06 — MCP tool titles and server metadata (#2803)

- Every MCP tool in `tools/list` has a `title`, a short display name such as `Search listings`; tool names are unchanged. Tool descriptions now say what each tool does, when it applies and its side effects in plain language.
- `initialize` and `server/discover` report `serverInfo` with the `title` `Aura Historia`, a `description`, `websiteUrl` and `icons`. Its `version` is the deployed release's source commit instead of `0.1.0`.
- The MCP host serves `GET /.well-known/openai-apps-challenge` for OpenAI's domain verification: the configured token as plain text, or `404` while none is configured.

## 2026-11-06 — MCP clients sign in with a Client ID Metadata Document (#2801)

- Public OAuth clients can now sign in without registration: a `client_id` that is the HTTPS URL of a Client ID Metadata Document identifies the client, and Aura fetches and validates the document from that URL. Such clients authenticate at `POST /v1/oauth/token` with `client_id` alone (`none`, no `client_secret`), keep S256 PKCE, may use `http://127.0.0.1`, `http://[::1]` and `http://localhost` callbacks on any port, and may request the ordinary-user scopes listed in discovery. They receive tokens that expire after one hour (`expires_in`) and no `third_party_exchange_code`. A disabled or denied client, or an unavailable or invalid document, returns `invalid_client`. The feature is configured per environment and enabled in every environment. See [OAuth](oauth.md#metadata-document-clients).
- While enabled, `GET /.well-known/oauth-authorization-server` returns `client_id_metadata_document_supported: true` and adds `none` to `token_endpoint_auth_methods_supported`.
- Added `GET /v1/oauth/metadata-document-clients?client_id=…&redirect_uri=…`: consent metadata for a metadata document client, with its name, optional client and logo URIs, the verified client and callback hosts, whether it lists only loopback callbacks, and `granted_scope`, the scopes the user already granted the client. It returns `400 OAUTH_INVALID_CLIENT` for an unusable document and `400 OAUTH_INVALID_REDIRECT_URI` when the document does not list the callback. Registered clients keep `GET /v1/oauth/clients/{clientId}`.
- Every authorization response now includes `iss` (RFC 9207), for registered clients too, and discovery returns `authorization_response_iss_parameter_supported: true`. Unknown callback parameters must be ignored; the Shopify app and the WooCommerce broker already do.
- `PATCH /v1/me/access-tokens` returns `403 FORBIDDEN` when it would add scopes to a metadata document client's access token or extend or remove its expiry. `POST /v1/oauth/introspect` reports the document URL as `client_id`.

## 2026-11-06 — ListingSource types and indexed sources by type (#2792)

- **Breaking change:** `POST /v1/admin/listing-sources` requires `listingSourceType`, one of `DEALER`, `AUCTION_HOUSE`, `MARKETPLACE` or `AUCTION_PLATFORM`. It records the source's primary sales model: dealers and auction houses sell their operator's own or consigned inventory at fixed prices or by auction, marketplaces and auction platforms host other sellers. A seller's storefront on a marketplace is classified by that seller. The type is descriptive only and does not affect ingestion, listing validation or Auction facts. Every existing ListingSource is a `DEALER`.
- `PATCH /v1/admin/listing-sources/{listingSourceId}` accepts `listingSourceType` to reclassify a source; `null` is rejected. The admin detail and list responses return `listingSourceType`, and `GET /v1/admin/listing-sources` filters by an exact `listingSourceType`, combinable with the other filters. `searchAfter` cursors issued before this change return `400 BAD_QUERY_PARAMETER_VALUE`; restart such a traversal.
- **Breaking change:** a `PROPOSED_LISTING_SOURCE` partnership application requires `proposal.listingSource.listingSourceType`, and application responses return it. Approval creates the ListingSource with that type; administrators correct it afterwards through the admin PATCH. Applications submitted earlier report `DEALER`.
- `GET /v1/overview` and the MCP `getPublicOverview` tool return `sourcesIndexedByType` with `dealers`, `auctionHouses`, `marketplaces` and `auctionPlatforms`. Each counts distinct ListingSources of that type with at least one `ACTIVE` listing, the rule `sourcesIndexed` uses, in the same calculation, so the values always sum to `sourcesIndexed`. All keys are always present.

## 2026-11-05 — Responses omit absent values instead of `null` (#2785)

- **Breaking change:** REST responses and MCP tool results omit absent members instead of returning `null`. Treat a missing member like the former `null`. A hidden image is now an empty image object, and the Party location resolution routes return `{}` when a location has no geocoding work.
- The public Auction directory `searchAfter` object omits absent `scope` members and `scheduled`. Cursors that still contain `null` members remain valid; an unsorted cursor carrying `scheduled` returns `400`.
- MCP tools with a bodyless outcome (`deleteWatchlistProduct`, `deleteUserAddress`, `deleteUserSearchFilter` and the notification seen and delete tools) return `{}` instead of `{"result": null}`.
- Unchanged: requests accept `null` where documented. Advertised shipping terms, shipping profile `content` and listing delivery configuration documents keep their required `null` members, because clients send them back unchanged.

## 2026-11-05 — Original and localized listing text in one object (#2784)

- **Breaking change:** listing `title` and `description` are now `{ "original": LocalizedTextData, "localized": LocalizedTextData }` objects instead of a single `LocalizedTextData`, and the flat `productTitle` and `productDescription` fields are removed. This applies to `GET /v1/product-listings/{productListingId}`, `GET /v1/product-listings/by-slug/{productListingTitleSlugId}`, watchlist, saved-search match and auction catalogue items, search and similar-listing summaries, and watchlist and search-filter notification payloads, and to the matching MCP tool results.
- `localized` is the text to show for the requested language. It is chosen from the translations and the original in the order requested language, `en`, `de`, then any other language, so it can be the original itself, and it is always present when the object is. `original` is the normalized source text and is omitted when the listing has none. Search and similar-listing summaries and notification payloads carry only `localized`. The object is omitted (or `null` in notification payloads) when the listing has no such text. Title and description are chosen separately, so their languages can differ.

## 2026-11-05 — Title language detected with the description (#2782)

- Newly normalized listings detect a title's original language together with its description instead of from the title alone, so titles of names, style periods or loanwords such as "Dutch Louis XV barometer" are no longer labelled with a language they are not written in. A title in another language than its description usually takes the description's language. Already stored titles keep their recorded language until a later revision of the listing is normalized.

## 2026-11-05 — Administrator review of Party-location geocoding (#2770)

- Added administrator-only `GET /v1/admin/party-location-resolutions`, a review queue of Party locations across all Parties whose geocoding is `BLOCKED`, `FAILED` or `AMBIGUOUS` without a selected candidate. Filter with optional `status`; page with `after` and `limit` (1–100, default 25) using the returned `next`. Each item holds the location as returned by the location routes and its current `resolution`.
- Added administrator-only `GET /v1/admin/parties/{party_id}/locations/{location_id}/resolution` and `POST` `.../resolution/request`, `.../resolution/accept-candidate` and `.../resolution/retry`. Each returns `{"resolution": ...}`, which is `null` when the location has no geocoding work. `request` takes `expectedRevision` and establishes work for locations created before geocoding. `accept-candidate` takes `expectedRevision`, `resolutionId`, `generation` and `candidateIndex` and applies one acceptable candidate to this location only. `retry` takes `expectedRevision`, `resolutionId`, `generation` and optional `force`, which also discards existing evidence and reviewed selections.
- A resolution exposes its ID, generation, bound location and input revisions, status, attempts, last failure category, automatically accepted and reviewed candidate indexes, and candidates with normalized geography, position, `acceptable`, provider and `attributionUrl`. Provider record references are never returned. Stale revisions or generations return `409 CONFLICT`; unacceptable or unknown candidates return `400 BAD_BODY_VALUE`; Party location managers who are not administrators receive `403`. Responses are `no-store`.

## 2026-11-05 — Geocoding results no longer expire (#2771)

- Retained geocoding evidence no longer lapses after 7 days for ambiguous results or 30 days for other outcomes. The `resolution` in `/v1/me/addresses` reads no longer turns `UNAVAILABLE` over time. Derived Party-location and listing geography, including reviewed candidate selections, stays until the address changes or a retry is forced.
- Anonymous listing, search, similar-listing and auction responses with shipping terms are no longer cached for a shorter time ahead of such a deadline.

## 2026-10-30 — Readable Party and ListingSource slugs (#2654)

- Parties and ListingSources created from now on get their slugified name as `partySlugId` or `listingSourceSlugId`, such as `antiques-and-more`, instead of the name followed by the full UUID. This covers `POST /v1/admin/parties`, `POST /v1/admin/listing-sources` (including a `NEW` operator Party) and the Party and ListingSource created when a proposed-source partnership application is approved. When another Party or ListingSource already holds that slug, the first free of `antiques-and-more-2`, `antiques-and-more-3`, and so on is used, so slugs stay unique.
- Slugs remain immutable: renaming never changes them, and existing slugs, including the UUID-suffixed ones, are kept and keep resolving. A slug freed by deleting an unused Party or ListingSource can be given to a later one with the same name. A slug conflict now returns `409 CONFLICT` only when the first 100 slug candidates for the name are all taken.

## 2026-10-30 — Bounded embedding and search-index requests (#2625)

- A text search on `GET /v1/product-listings` no longer waits for a stalled embedding provider until the request times out with `408`. When the query embedding takes longer than about three seconds, a first page returns BM25 results, and a semantic continuation returns `503 PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE`; retry it with the unchanged cursor. Creating or updating a search filter whose text query needs an embedding returns `503` after the same deadline. Searches without text are unaffected.
- `GET /v1/product-listings` and `GET /v1/product-listings/{productListingId}/similar` return `503 PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE` when the search index does not answer within about four seconds, instead of waiting until the request times out with `408`.

## 2026-10-30 — Bounded Cognito signing-key refresh (#2621)

- Cognito bearers naming a signing key the API has not cached are still rejected with `401`, but no longer refetch Cognito's signing keys on every request. A newly published Cognito key is accepted within about fifteen seconds.
- After a failed signing-key fetch, bearers whose key the API instance has not cached get `503` for up to ten seconds instead of retrying the fetch on each request; already cached keys keep working. Malformed key material in Cognito's JWKS now yields `503` like an unreachable JWKS instead of `500`. See the [front-door contract](http-api-front-door.md#route-and-authentication-boundary).

## 2026-10-30 — Admin search cursors survive changes to the last item (#2623)

- `GET /v1/admin/parties`, `GET /v1/admin/users` and `GET /v1/admin/listing-sources` return an opaque `searchAfter` that carries the sort position of the last returned item instead of its ID. Deleting that item, or changing it so it no longer matches the filters, no longer ends the traversal with an empty terminal page while later matches remain; the next page continues after its former position. Ordering, sort fields, defaults and page sizes are unchanged.
- **Breaking change:** `searchAfter` is valid only with the filters and sort that returned it. Malformed cursors, cursors returned for other filters or sort, and the Party, User or ListingSource ID cursors issued before this change (including the User JSON-array form) return `400 BAD_QUERY_PARAMETER_VALUE` for `searchAfter`; restart such a traversal without `searchAfter`.

## 2026-10-29 — WooCommerce deletion of backfilled products (#2606)

- `product.deleted`, and `product.created`/`product.updated` with status `trash`, `draft`, `pending` or `private`, now withdraw the listing whose `sourceListingId` is the WooCommerce product `id`, even when it was so far only created or changed through the partner API, such as by the extension's catalogue backfill. Previously such a deletion was acknowledged with `204` but had no effect; only a deletion after an applied live product webhook withdrew the listing. Listings left `ACTIVE` by earlier deletions are not repaired; withdraw them through the partner API. Signed-request and `204` admission semantics are unchanged.

## 2026-10-28 — Mutable listing title and description (#2597)

- Ordinary updates, existing/restoring upserts, admin and partner management PATCH, and synchronous/asynchronous partner batches accept localized `title` and `description`: omit to preserve, send `null` to clear, or send `{text, language}` to set. Invalid submitted titles remain errors. Identity and public slug stay stable. Shopify/WooCommerce descriptions remain ignored.
- History adds `TITLE_CHANGED` and `DESCRIPTION_CHANGED` with full previous/current original localized values, including null for absence. Meaningful edits refresh guarded title translation, content assessment and embeddings asynchronously; obsolete translations stop overriding current text immediately. Whitespace-equivalent text preserves stored formatting and produces no text delta or enrichment work.

## 2026-10-27 — ListingSource platform technology (#2567)

- Admin ListingSource create, PATCH, details, and search support optional `platformTechnology` metadata and an exact search filter. Codes are open ASCII SCREAMING_SNAKE_CASE strings of 1–64 characters; reuse codes such as `SHOPIFY`, `WOOCOMMERCE`, `BIGCOMMERCE`, and `SHOPWARE`.
- Creation omission or null records no platform; PATCH omission preserves it, null clears it, and a code replaces it. Reads omit absent values. Existing sources remain unset. Platform metadata is independent of ingestion configuration and is excluded from public and partner representations.

## 2026-10-27 — Unprocessable queued listing commands no longer stall their listing (#2548)

- A queued listing command that can never apply as delivered (an unreadable command, a command or WooCommerce delivery identity reused for different content, or invalid stored state) is now set aside for operator review when it is delivered again, about 4.5 minutes later, instead of being retried for about 22 minutes. Later commands for the same listing or WooCommerce product wait behind it for at most that long, and are no longer set aside unapplied when they were queued together with it. A later command that depends on a set-aside one, such as an update after a set-aside create, is rejected as for a missing listing. Admission responses are unchanged.

## 2026-10-27 — Prompt WooCommerce and async ingestion application (#2522)

- A queued listing command that current state deterministically rejects (for example a missing or withdrawn target, an existing listing, a revoked grant or invalid content) is now dropped after one attempt instead of being retried for about 22 minutes. Later commands for the same listing or WooCommerce product no longer wait behind it, and commands for other listings never do. Admission responses are unchanged; resubmit corrected input under a new `Idempotency-Key`.
- WooCommerce `related_ids` remains an accepted provider field but is omitted from persisted raw source evidence, like `description`. WooCommerce sends a random sample of related products, so repeated deliveries of an unchanged product are now recognized as unchanged.
- Distinct WooCommerce deliveries with the same `date_modified_gmt` second, including the `product.created` and `product.updated` pair of one save, are now applied in arrival order instead of failing. Deliveries of different products, or with different content, that share a WooCommerce delivery ID (WooCommerce derives it from the webhook and the current second) no longer collide.
- After a `product.deleted` (Trash), a later `product.updated` with status `publish` restores the listing when its `date_modified_gmt` is after both Aura's receipt of the deletion and every modification time already known for the product. Updates that may predate the deletion are ignored instead of blocking the product permanently, and a publish with the same `date_modified_gmt` as a trash or draft update never restores the listing. Signed-request, HMAC and `204` admission semantics are unchanged.

## 2026-10-26 — WooCommerce variation webhooks (#2523)

- `POST /v1/webhooks/woocommerce/{listingSourceId}` treats `product.created` and `product.updated` payloads with `type: variation` as authorized ignored events whatever their `status` (bodyless `204`, no queue send, receipt or listing). They previously created a second listing keyed by the variation ID. The parent's own `product.updated`, which WooCommerce delivers after saving or deleting a variation, refreshes the parent's listing. `product.deleted` is unchanged and never withdraws a variation's parent.

## 2026-10-25 — Consumer-only MCP catalogue (#2481)

- **Breaking change:** MCP removes all 36 partner tools: listing management, synchronous and asynchronous listing batches, Shopify ingestion configuration, party locations, source-location defaults, shipping profiles/defaults and listing delivery. `tools/list` returns the 38 consumer operations (12 public, 26 private-user) on one page without `nextCursor`; a call naming a removed tool fails as an unknown tool (`-32602`). Partner workflows continue unchanged through REST. The endpoint, transport, OAuth contract, scopes and the retained tools' names, schemas and behavior are unchanged. See the [MCP contract](mcp.md#partner-workflows-use-rest).

## 2026-10-25 — Wildcard REST browser CORS

- REST Gateway CORS now returns `Access-Control-Allow-Origin: *` for browser origins in both stages, including ephemeral `*.bitter-frog-5102.workers.dev` previews. Allowed methods, headers, exposed headers, and all API authorization requirements are unchanged. Cross-origin callers may supply bearer tokens in `Authorization`, but `credentials: "include"` is incompatible with wildcard CORS. MCP's separate explicit origin restrictions and Cognito registered redirect URIs are unchanged.

## 2026-10-23 — Bounded listing shipping reads (#2444)

- **Breaking change:** search, similar listings, watchlist, saved-search matches and auction catalogues return a bounded `item.shipping` summary with optional `eligibility`, `requiredInputs`, `explanations` and an independent `collection` summary. `userState.shipping` adds at most one `pricePreview` (service, explicit basis and price, in the requested currency when convertible), required `attribution` and a `display` valuation only when the preview was converted. Collections no longer return terms, converted per-zone rates, options or zone/service indices, including the detail-shaped watchlist, match and catalogue items (`PersonalizedProductListingCollectionDetailsData`).
- **Breaking change:** detail by ID/slug and the watchlist update response keep effective terms in a read representation without `schema`, null assertions, dispatch origins or collection sites. A converted value appears as `display_price` beside the source `price`, with one shared `display` valuation only when a value was converted. `userState.shipping` keeps a minimal `destination` and lists self-contained `options` naming their service and rate; `charge` appears only when calculable.
- Listing reads no longer return `listingRevision`, `sourceRevision`, `defaultRevision`, `profile`, `listingEvidence`, `evaluatedAt`, `shippingReasons`, `collectionReasons`, `notices`, `reasons`, `applicability`, `selectedZone`, `serviceIndex`, `bindingQuote` or `completeLandedCost`. Absent optional values are omitted instead of serialized as null, and `item.shipping` is omitted when nothing is asserted. MCP tools share these shapes and generated output schemas. Shipping management, delivery configuration, import and write protocols are unchanged. See [shipping](shipping.md#shipping-on-listing-reads) and [OpenAPI](swagger.yaml).

## 2026-10-23 — Complete partner MCP catalogue (#2255)

- Compose the 36 selected partner tools with the existing 38 public and private-user tools in one 74-operation catalogue. Clients must follow `tools/list` continuation across both pages. Partner tools retain current delegated scopes and service-owned source/party authority, complete shared contracts, version checks and explicit partial/admission outcomes. WooCommerce secret configuration remains excluded. See the [partner manifest](https://github.com/aura-historia/backend/blob/753a3b9395da1ce4cada94fb63078f907a8ac93d/src/aura-historia-mcp/partner-operations.json) and [workflow and retry contract](https://github.com/aura-historia/backend/blob/753a3b9395da1ce4cada94fb63078f907a8ac93d/docs/mcp.md#partner-workflow).

## 2026-10-23 — Listing delivery MCP family (#2254)

- Define source-keyed delivery inspection, versioned change and single-command asynchronous submission through the existing application services. Shared contracts preserve every delivery field, public reference, import, version and outcome. Admission retains the full source-local identity and shared retry/uncertainty report without claiming committed mutation. See the [delivery tool contract](https://github.com/aura-historia/backend/blob/753a3b9395da1ce4cada94fb63078f907a8ac93d/docs/mcp.md#listing-delivery-management).

## 2026-10-23 — Partner ingestion MCP family (#2253)

- Define four asynchronous listing admission tools and non-secret Shopify configuration through the existing application use cases. Admission reports preserve original positions, effective retry keys and published/rejected/not-attempted/unknown outcomes; queue admission is distinct from committed state. Raw MCP arguments retain strict DTO duplicate-field validation. REST response bodies and key headers remain stable. WooCommerce configuration remains excluded. See the [ingestion contract](https://github.com/aura-historia/backend/blob/753a3b9395da1ce4cada94fb63078f907a8ac93d/docs/mcp.md#asynchronous-partner-ingestion-and-shopify-configuration).

## 2026-10-23 — Shared synchronous partner listing batches (#2252)

- Add the four synchronous partner batch MCP family operations with complete shared REST item contracts. Results explicitly distinguish completed, partial and failed execution and retain original indices, source IDs, successful identities and safe per-item failures. All input conversion precedes writes; items execute sequentially in independent transactions. See the [batch contract](https://github.com/aura-historia/backend/blob/753a3b9395da1ce4cada94fb63078f907a8ac93d/docs/mcp.md#synchronous-partner-listing-batches).

## 2026-10-23 — Granted listing-source pages (#2249)

- **Breaking development change:** `GET /v1/me/listing-sources` (`getMyListingSources`) returns `{ items, next? }` instead of an array. It accepts `size` (default 50, range 1–100) and opaque `after`; callers must follow `next` until absent to enumerate every eligible source. Every page rechecks current grants and delegated `listing-sources:read`; continuations are bound to the authenticated actor and stable source-name/ID ordering. The browser source selector must consume this page contract.

## 2026-10-21 — Authenticated MCP and Aura OAuth (#2228)

- The stable MCP endpoint now exposes 38 operations: the existing 12 public tools plus 9 own-account/address/destination, 7 saved-search/match-feedback, 4 watchlist and 6 notification tools. Protected families retain complete shared REST contracts, independent read/write scopes, ownership, quotas, pagination and version conflicts. Mutations preserve their existing retry semantics and are never automatically retried. See the [MCP contract](mcp.md) and [authenticated manifest](../src/aura-historia-mcp/authenticated-operations.json).
- Ten public listing, history, auction and source tools accept validated delegated context. Private listing sections follow their individual read scopes; hidden-item, tier and sensitive-image policy applies independently. Anonymous access remains available, and location discovery and public overview remain anonymous. Published integer schemas include unsigned bounds matching the existing wire types.
- MCP revalidates opaque Aura credentials, expiry, revocation and user suspension on every request. Protected calls use HTTP `401`/`403` challenges with resource metadata and complete required scope sets; invalid supplied credentials never become anonymous. Authentication-store outages return `503`. Both protected-resource metadata paths identify the exact MCP resource and matching Aura issuer.
- `GET /v1/oauth/authorize` and `POST /v1/oauth/token` accept one optional `resource` from the configured environment's exact REST/MCP identifiers. Authorization codes retain that binding; exchange may repeat it or omit it to inherit the binding. Foreign, other-environment, empty, repeated or substituted resources return `400 invalid_target`. Existing integrations omitting `resource` retain the shared Aura default, and opaque tokens remain usable across both transports with their existing scopes and revocation.
- Public RFC 8414 metadata at `/.well-known/oauth-authorization-server` advertises the matching browser consent URL, canonical `/v1/oauth/token`, authorization code, S256 and `client_secret_post`. It omits refresh grants, dynamic registration, CIMD, revocation/introspection discovery and authorization-response `iss` support. First-party approval still defaults to nonexpiring tokens, which omit `expires_in`; no token migration or refresh token is introduced.
- OAuth authorization input and token/revocation/introspection failures use standard, secret-free OAuth JSON errors. Invalid clients return `401 invalid_client`; unknown authorization clients return `400 invalid_request`. Duplicate parameters and malformed form/query encoding are rejected. Credential responses, redirects and protocol errors carry `Cache-Control: no-store` and `Pragma: no-cache`. REST client-management and first-party authentication/authority errors retain their existing vocabulary. See the [OAuth contract](oauth.md).

## 2026-10-20 — Complete listing-search filter documentation (#2235)

- OpenAPI now documents the existing `orderability` and `includeUnspecifiedAvailability` query filters on `GET /v1/product-listings`. They retain the same availability-query semantics as saved searches.

## 2026-10-20 — Anonymous MCP catalogue (#2239)

- Add twelve anonymous listing, history, auction, source, location and overview tools at the canonical MCP endpoint, using the existing operation IDs and complete shared contracts. Search retains its full filters and continuations; listing history remains complete and unpaginated. Newsletter, private/write/admin and control-plane operations are excluded. See the [public MCP contract](mcp.md#public-catalogue) and [selected-operation manifest](../src/aura-historia-mcp/public-operations.json).

## 2026-10-20 — Delegated credentials cannot obtain OAuth credentials (#2214)

- `GET /v1/oauth/authorize` now requires a Cognito access JWT. A valid Aura Historia access token, including one with `access-tokens:write` and every requested scope, receives `403 FORBIDDEN` and no authorization code is issued. Previously such a token could approve a request and obtain a non-expiring OAuth token that outlived it. Approvals made with a Cognito access JWT and token issuance at `POST /v1/oauth/token` are unchanged.
- `POST /v1/admin/oauth-clients` now requires a Cognito access JWT because its response contains a new client secret. An administrator's Aura Historia access token receives `403 FORBIDDEN` and no client is registered. OpenAPI no longer lists `AccessTokenAuth` for this operation. Reading, updating and deleting OAuth clients keep accepting administrators' Aura Historia access tokens with the existing scopes.

## 2026-10-20 — REST base path development cutover (#2216)

- **Breaking development change:** all REST operations now use `/v1/...` on `https://api.aura-historia.com` and `https://api.stage.aura-historia.com`, replacing `/api/v1/...`. The old routes are removed without aliases, redirects or a deprecation period. Generated `Location` headers use `/v1/...`; operation IDs, authentication, request/response schemas and operation/retry semantics are unchanged.
- Update backend callers (including webapp OAuth consent approval), advertised Aura OAuth authorization/token endpoints, and registered WooCommerce/Loops HTTP webhook destinations together. Client callback URLs, webapp-owned `/api/...` routes and third-party provider API URLs are independent and must not be rewritten unless they actually target a renamed backend route. See the [front-door cutover requirements](http-api-front-door.md#rest-client-and-provider-configuration).
- Earlier entries retain the paths that applied when they were published.

## 2026-10-20 — Scoped personalization for delegated tokens (#2213)

- Aura Historia access tokens now receive each `userState` section only with its read scope: `watchlist` needs `watchlist:read`, `notification` needs `notifications:read`, `searchFilter` needs `search-filters:read`, and `contentVisibility` needs `users:read`. This applies to product-listing detail by ID and slug, search, similar listings, auction catalogues, watchlists and saved-search matches. These tokens previously received every section regardless of scope.
- Sections without their scope are omitted rather than returned as `false` or empty values. `userState` is omitted when no section applies. `ProductListingUserStateData` therefore no longer requires `watchlist`, `contentVisibility`, `notification` or `searchFilter`; regenerate clients that assumed them. `userState.shipping` keeps its existing `users:read` requirement.
- `PATCH /api/v1/me/watchlist/{productListingId}` still needs only `watchlist:write` to apply the update, but its response follows the same read scopes: the updated `userState.watchlist` now also requires `watchlist:read`.
- Undisclosed state still applies to the listing: matches hidden by the saved-search quota remain redacted, and the stored content preference still decides image visibility. Cognito users and anonymous callers are unaffected.

## 2026-10-20 — Delegated access-token management cannot expand authority (#2212)

- `POST /api/v1/me/access-tokens` now requires a Cognito access JWT. A valid Aura Historia access token, including one with `access-tokens:write`, receives `403 FORBIDDEN` and no token is created. OpenAPI no longer lists `AccessTokenAuth` for this operation. Integrations that minted tokens with an Aura access token must create them while signed in instead.
- `PATCH /api/v1/me/access-tokens` called with an Aura Historia access token may still rename a token, narrow its `scopes` to a subset of the current ones (including `[]`) and set `expires` no later than the current expiry, or to any time when the token has none. Adding a scope, extending the expiry, or sending `expires: null` for a token that has an expiry returns `403 FORBIDDEN` and leaves the token unchanged. This includes the bearer token itself. Cognito access JWT callers are unaffected, and `DELETE` keeps its existing rules.

## 2026-10-19 — Loopback OAuth redirect URIs at the edge (#2206)

- CloudFront no longer applies its EC2 metadata SSRF and IPv4 remote-file-inclusion request checks to OAuth client registration and update (`POST /api/v1/admin/oauth-clients`, `PATCH /api/v1/admin/oauth-clients/{client_id}`), `GET /api/v1/oauth/authorize` or `POST /api/v1/oauth/token`. Contract-valid loopback HTTPS redirect URIs, such as `https://localhost:3458/oauth/callback` used by Shopify CLI `--use-localhost` development, therefore reach the API's redirect URI validation. Registering that URI previously failed with an HTML `403` (`Request blocked.`) before authentication or validation. Redirect URI validation is unchanged, and other routes keep these checks.

## 2026-10-19 — OAuth credential errors no longer echo input (#2207)

- `POST /api/v1/oauth/token`, `/introspect` and `/revoke` no longer include the submitted value in the problem `detail` when `client_secret` or `token` is malformed, for example a mistyped value or an access token sent as `client_secret`. Status and error codes are unchanged: a malformed `client_secret` returns `401 INVALID_CREDENTIALS`, a malformed `token` returns `400 BAD_BODY_VALUE`. Both now identify the form field in `source` and use a fixed `detail`. Clients that parsed the old message should rely on `error` and `source.field` instead.

## 2026-10-19 — Normalized listing title typography (#2201)

- ProductListing titles in listing, watchlist, search and history responses no longer contain decorative typography. Styled letters and digits such as `𝐄𝐢𝐧`, `Ⓥⓐⓢⓔ` or `ＶＡＳＥ` are returned as ordinary text, and emoji and ornamental symbols are removed without joining the neighbouring words. Accented and non-Latin letters, punctuation, identifiers and `©`, `®` and `™` are unchanged. Existing listings are presented in normalized form; their public slugs do not change.
- Partner listing writes normalize submitted titles the same way and reject a title without remaining text, such as a blank or emoji-only title, with `BAD_BODY_VALUE`. Synchronous `POST`/`PUT` batches fail with `400`; asynchronous batches report the item as a non-retryable failure. Blank titles were previously stored as empty text.

## 2026-10-19 — Public catalogue overview (#2196)

- New anonymous `GET /api/v1/overview` returns aggregate counts for the public catalogue: `sourcesIndexed`, `liveObjects`, `countries`, `languages` and `newObjectsLast7Days`. Hourly maintenance recalculates them together from PostgreSQL about every six hours; `asOf` is the UTC time of that calculation. It has no filters or personalization and returns no per-source, per-partner or per-user details. Before the first calculation, and while PostgreSQL is unavailable, it returns `503 OVERVIEW_TEMPORARILY_UNAVAILABLE`; an invalid stored calculation returns `500 OVERVIEW_INTERNAL_ERROR`.
- Anonymous `200` responses use `public, max-age=0, s-maxage=900, stale-if-error=0`, so figures are normally at most about seven hours old. Query strings never change the representation; request it without one, since each distinct query string is cached separately. Credentials are not evaluated, but any `Authorization` header makes the response `private, no-store`; request it without a bearer token. Cache lifetimes of existing endpoints are unchanged.

## 2026-10-19 — Strict NONE browsing destination (#2164)

- `PUT /api/v1/me/browsing-destination` rejects a `NONE` destination carrying any member besides `kind` (for example `{"kind":"NONE","country":"FR"}`) with `400 BAD_BODY_VALUE`, as the `BrowsingDestination` schema declares. Previously such a request returned `200`, incremented the version and cleared the existing preference.

## 2026-10-19 — Saved search-filter contract (#2163)

- Saved search-filter response schemas no longer declare `createdBy` or `updatedBy`, matching POST, GET, PATCH and list responses. The POST schema now includes the implemented optional `notifications` flag, which defaults to `true`.
- Every top-level PATCH field accepts `null` as an unchanged value, including `name`, `notifications`, `state`, `search` and `acceptShippingDestination`. Nested search criteria retain their documented clearing rules.
- FREE saved searches reject geography and shipping criteria with `SEARCH_FILTER_RESTRICTED_FEATURE` on creation, addition or activation. Existing affected FREE filters become inactive with their criteria retained. PRO and ULTIMATE allow both predicates in full. Inactive filters can retain or clear existing restricted criteria.

## 2026-10-19 — Personalized watchlist PATCH response (#2162)

- `PATCH /api/v1/me/watchlist/{productListingId}` now returns the documented personalized product details (`item` and `userState`), including for an empty `{}` no-op, instead of a bare watchlist entry. `userState.watchlist` reflects the updated activation and notification settings; hidden/withdrawn redaction is preserved. POST responses are unchanged.
- The route now honors `language` and `currency` (defaults `en` and `EUR`) and rejects unsupported values with `400 BAD_QUERY_PARAMETER_VALUE` before updating the entry. Delegated callers still need only `watchlist:write` for the update and its response.
- OpenAPI no longer permits `WatchlistProductPatch.state: null`, matching the existing `400 BAD_BODY_VALUE` behavior. Omit the field to leave activation unchanged.

## 2026-10-19 — CORS-exposed trace headers (#2159)

- Browser clients can now read the `X-Request-Id` and `X-Correlation-Id` response headers on uncached API routes, as documented. API Gateway previously exposed only `Idempotency-Key` through CORS. The six cache-enabled discovery behaviors still remove both trace headers at CloudFront.

## 2026-10-19 — Cognito account deletion (#2170)

- Self-service and administrator account deletion now durably request Cognito profile removal in the account deletion transaction. Backend credentials remain immediately invalidated; HTTP `204` confirms business deletion while provider removal retries asynchronously.
- The signup address becomes available after provider removal. A new signup creates a new account; deleted identity fences reject delayed registration callbacks. Minimal identity metadata is retained for replay protection and provider retry reconciliation. See [account lifecycle](account-lifecycle.md).

## 2026-10-19 — ARS shipping currency (#2160)

- The OpenAPI `ShippingCurrencyCode` enum now includes `ARS`, matching `CurrencyData`. Shipping profile and import amounts and listing shipping display prices (for example `?currency=ARS`) already accepted or returned `ARS`; clients generated from the old contract rejected those payloads and must be regenerated.
- Saved searches in `ARS` whose shipping maximum requires FX conversion now record matches. Previously, matching such a listing failed instead of creating a match.

## 2026-10-19 — ProductListing search cursor validation (#2158)

- `GET /api/v1/product-listings` rejects malformed inner `searchAfter` sort values or an incorrect sort value count with `400 BAD_QUERY_PARAMETER_VALUE`, identifying `searchAfter` as the query field, instead of returning `503`. Cursors remain opaque and must be passed back unchanged with the same search parameters.
- Continuations retain their original keyword or semantic ranking across embedding-provider recovery or failure. A semantic continuation that cannot obtain an embedding returns `503 PRODUCT_LISTING_TEMPORARILY_UNAVAILABLE` and can be retried with the unchanged cursor.

## 2026-10-19 — Edge request-body limit (#2154)

- JSON request bodies up to the documented 1 MiB limit now reach the API through CloudFront. Bodies above 8 KiB, such as larger shipping profiles or ingestion batches, were previously rejected with an HTML `403` before authentication or validation.
- Requests declaring a `Content-Length` above 1 MiB are rejected at the edge with `413` and the `BAD_BODY_VALUE` error body.

## 2026-10-19 — Synchronous Partner API authorization and conflict documentation (#2169)

- The OpenAPI contract for synchronous batch `POST`, `PATCH`, `PUT` and `DELETE` on `/api/v1/listing-sources/{listingSourceId}/product-listings` no longer claims that Aura Historia administrators are allowed callers. As enforced, each entry requires a user with a Partnership grant for the path ListingSource; administrator role alone returns `403 FORBIDDEN`. Administrators use `/api/v1/admin/product-listings`. An authenticated empty array returns `200 []` without Partnership or scope checks.
- The batch response declarations now include the first-failure statuses the API already returns: `409 CONFLICT` for `POST`, `PATCH` and `PUT`, `404 AUCTION_NOT_FOUND` / `PRODUCT_LISTING_NOT_FOUND` where applicable, and `503 AUCTION_TEMPORARILY_UNAVAILABLE`. Runtime behavior is unchanged.

## 2026-10-19 — Saved search-filter `excludeProductListingId` (#2179)

- Saved search filters name the excluded-listings field `search.excludeProductListingId`, matching the `GET /api/v1/product-listings` query parameter. This applies to `POST /api/v1/me/search-filters` request bodies and all search-filter responses. `search.excludeProductId` is no longer read or returned; existing filters keep their exclusions and now return them under the new name. Invalid values report `search.excludeProductListingId` as the body field. Free-tier allowed fields are unchanged apart from the new name.

## 2026-10-19 — Search `excludeProductListingId` documentation (#2155)

- The OpenAPI contract for `GET /api/v1/product-listings` now names the exclusion query parameter `excludeProductListingId`, which is the name the API has always read. The previously documented `excludeProductId` was never supported on this endpoint and is ignored; clients generated from the old contract must switch to `excludeProductListingId`. Values must be strict `pl_` TypeIDs. Saved search-filter bodies are unchanged.

## 2026-10-19 — ProductListing search default page size (#2157)

- `GET /api/v1/product-listings` without `size` now returns up to the documented default of 21 listings per page, for both keyword and semantic search. Previously it returned 10 (keyword) or 20 (semantic).

## 2026-10-19 — Product search sort validation (#2156)

- `GET /api/v1/product-listings` applies `sort` without `order` using descending order instead of silently falling back to the default relevance ordering.
- Invalid `sort` or `order` values now return `400` (`BAD_SORT_VALUE` / `BAD_ORDER_VALUE`) even when the other parameter is absent. `order` without `sort` returns `400 BAD_SORT_VALUE`.

## 2026-10-19 — Percent-encoded deep-object query keys (#2153)

- All query parameters accept nested `deepObject` keys with percent-encoded brackets (for example `geography%5Bcountries%5D%5B0%5D=DE`, as produced by standard HTTP client encoders) exactly like literal brackets. Listing search geography and shipping filters were previously ignored for such keys, returning unfiltered results, and Party-location discovery rejected them with `400 BAD_QUERY_PARAMETER_VALUE`. Encoded keys now apply the same predicates, validation, pagination cursors and cache behavior.

## 2026-10-19 — Unicode saved-search names (#2161)

- Saved-search `name` limits now count Unicode characters, as documented. Names of up to 255 characters, including multibyte characters, are accepted on create and update instead of returning `500 SEARCH_FILTER_INTERNAL_ERROR`. Longer names are truncated to 255 characters.

## 2026-10-18 — Consistent entity freshness (#2032)

- ProductListing `updated` now advances for every committed change to listing-owned state, including enrichment: title translations, embedding, effective geography, effective shipping summary, content assessment and newly accepted delivery evidence. It is strictly increasing per listing, and each new value has millisecond precision. Enrichment still does not change `expectedVersion` or public history; FX captures and response-time conversion never advance it.
- Saved-search scheduled matching applies the same `updated` interval to every filter. Shipping filters no longer revisit older listings on every run: an older listing becomes eligible after an actual persisted change (for example a shipping profile/default or geography change), and FX-only threshold crossings no longer create matches for listings outside the interval.
- Partnership `updated` advances when memberships or listing-source grants change. Repeating an identical notification `seen` state succeeds without changing the notification's `updated`.

## 2026-10-17 — Token revocation enforcement

- Cognito session revocations requested through the administrator API are enforced by a persisted cutoff in the existing identity lookup, without a live Cognito status request. Signed `auth_time` and `iat` are required; refresh cannot bypass the cutoff. A 60-second clock-skew allowance can temporarily reject fresh logins. Provider errors can leave local revocation applied. Revocations made only in Cognito remain unobserved until JWT expiry.
- OAuth token revocation rejects tokens issued to another client and personal access tokens with `403 FORBIDDEN`, preserving them. Unknown and already-revoked tokens still return `200`.

## 2026-10-17 — Advertised shipping and collection (#1997)

- Listing detail, search, similar, watchlist, saved-search match and auction catalogue responses include `item.shipping`: current advertised terms, observation/dependency information and converted rates in the requested display currency. These are advertised arrangements, not checkout quotes or landed-cost totals.
- Users with an authorized selected browsing destination also receive `userState.shipping`, including uncertainty when purchase inputs are missing. Delegated personalization requires `users:read`. Hidden/withdrawn entries expose no shipping; sites and private address identities are omitted. Authenticated responses/errors are `no-store`.
- Search and saved filters support whole-country shipping, optional service, per-item maximum and independent collection-offered predicates. Maximums compare source currency by default; explicit `WHOLE_COUNTRY_PER_ITEM_FX_V1` uses the declared target currency and pinned FX snapshot. Indexed membership/counts may lag current response terms.
- Saved shipping destinations are fixed private country snapshots; address/preference edits do not move them. Optional `acceptShippingDestination` checks an explicitly authored country against an owned address or selected preference. FX-mode matches expose their immutable shipping valuation basis.
- Added source-scoped shipping profile list/detail, idempotent creation, complete replacement, retirement/restoration and default assign/clear APIs for administrators and authorized source operators. Commands require current management/default revisions; missing/retired references do not fall back to another profile. Delegated credentials require `listing-sources:read/write`.
- Added protected source-keyed listing delivery inspection, revision-checked PATCH and asynchronous submission for selection, rate inputs and independent shipping/collection overrides. Delegated credentials require `product-listings:read/write`. Public listing history adds address-free `DELIVERY_CHANGED`.
- Management commands accept optional incremental import identity, ordering and acquisition metadata. Stable object keys support recovery, exact retries retain identity, and manual components are protected. Provider scope is source plus enabled method. Terms continue until changed, withdrawn or authority is revoked; observation age alone never expires them.

See [shipping](shipping.md) and [OpenAPI](swagger.yaml) for request shapes, concurrency and failure behavior.
## 2026-10-15 — Argentine peso support (#2095)

- Currency fields now accept `ARS` (Argentine peso), including user preferences, ListingSource configuration and fallback currency, listing prices, and search filters. Amounts use two ISO 4217 minor-unit decimal places.

## 2026-10-14 — Keyless address and Party-location creation (#2078)

- `POST /api/v1/me/addresses` and `POST /api/v1/parties/{party_id}/locations` accept creation without `Idempotency-Key`. Legacy headers are ignored, including invalid/repeated values, and are not echoed. Each accepted ordinary create assigns a new ID, even for equal content; keys provide no deduplication or result recovery.
- Automatic creation retries can produce duplicates. After an ambiguous timeout, refresh current state and reconcile before creating again; address/label equality cannot conclusively identify the original request.
- Relocation atomically retires the old location and creates its replacement using the old expected revision. Repeating a committed relocation with that revision returns `409` without another replacement.

## 2026-10-13 — Saved-search matching across tiers (#2040)

- Active ordinary and enhanced saved searches discover matches in scheduled runs. Each run evaluates the first up to 50 eligible candidates independently; rejected candidates do not stop discovery. Matching remains bounded and subject to projection lag.
- Free uses listing title/description, Pro adds up to one image, and Ultimate adds up to four images and enhanced instructions when supplied. Filters with only structured constraints require no semantic evaluation. Plan reconciliation preserves authored instructions and fences obsolete matching results when permitted evidence changes.

## 2026-10-13 — Partner ProductListing management (#2039)

- Added source-scoped management directory/detail, versioned single-listing PATCH/DELETE and explicit POST restore. Path parameters use `listingSourceId` and `productListingId`. PostgreSQL reads include both ACTIVE and WITHDRAWN listings and expose `expectedVersion`; summaries use bounded filters and source-bound keyset cursors. Responses and errors use `private, no-store`.
- Every route requires an active Partnership grant for the path ListingSource. Delegated reads require `product-listings:read`, mutations require `product-listings:write`; administrator role alone grants no access. Listings outside the authorized source return the same `404 PRODUCT_LISTING_NOT_FOUND` as missing listings.
- Mutations share admin field validation, optimistic concurrency, lifecycle and atomic event behavior. Withdrawal retains history and relationships; restore never creates a listing or recreates availability. Batch/async ingestion, PUT upsert/restore, public discovery and administrator authorization keep their existing behavior.

## 2026-10-13 — Party location manager directory (#2044)

- Added administrator-only `GET /api/v1/admin/parties/{party_id}/location-managers`, with optional exact `userId` and `access=EXPLICIT|PARTNERSHIP` filters. Each user appears once with email, optional names and all independent current access reasons; Partnership reasons include active `partnershipIds`. Grant timestamps are not stored or returned. Revoking an explicit grant preserves Partnership access; suspended/deleted users and dissolved Partnerships are excluded.
- Delegated credentials require `parties:read`. Results use ascending user UUID keyset pagination with `size` clamped to 1–100 (default 21); terminal pages omit `searchAfter`. Responses and errors are `no-store`; unknown Parties return `404 PARTY_NOT_FOUND`.

## 2026-10-13 — ProductListing administration (#2038)

- Added admin ProductListing directory/detail, PATCH, retained DELETE withdrawal and explicit POST restore. Reads include active/withdrawn originals and privileged canonical image URLs. Responses and errors use `private, no-store`; public discovery and image filtering are unchanged.
- Delegated admin reads require the new `product-listings:read` scope; writes require `product-listings:write`. Persisted administrator authority is always required for HTTP users, without a Partnership prerequisite. The forward scope migration accepts the new scope without broadening existing grants.
- Mutations require `expectedVersion`, preserve immutable identity/text and use the ordinary atomic state/event pipeline. Stale/racing writes return `409 PRODUCT_LISTING_CONCURRENCY_CONFLICT`; PATCH of withdrawn listings returns `409 PRODUCT_LISTING_WITHDRAWN`. No-ops preserve versions and timestamps. Later ingestion can overwrite edits or restore withdrawn listings; downstream effects converge asynchronously.

## 2026-10-12 — Periodic saved-search matching (#2036)

- New saved-search matches are discovered by scheduled matching of active enhanced filters only. Non-enhanced filters no longer discover new matches. Notifications for newly discovered matches wait for a scheduled run rather than listing-change processing. Saved-filter CRUD, historical match records, feedback and notification settings are unchanged; request and response shapes are unchanged.

## 2026-10-12 — Geographic discovery and private addresses

- Listing search and saved filters accept one `geography` predicate: ISO countries/subdivisions, an explicit numeric origin, a radius with units, strict/approximate precision and optional distance order. Listing summaries expose one source-derived geography; backend inventory applicability determines eligibility. Strict proximity requires premises evidence. Geographic responses are `private, no-store` and accept projection lag. Saved origins are private snapshots independent of address edits/preferences.
- Added anonymous `GET /api/v1/party-locations` with bounded keyset discovery. Active locations permit exact eligible geography; public views exclude raw addresses, management evidence and revision tokens.
- Added protected PartyLocation management under `/api/v1/parties/{party_id}/locations`, supporting multiple sites, idempotent creation, same-site correction, relocation and retirement/restoration. Mutations require current revision. Administrators, active partnership members or explicit location managers may operate; delegated callers also require the relevant Party scope. Admin grant/revoke routes manage independent location grants.
- Added protected and admin ListingSource `location-default` GET/PUT/PATCH/DELETE routes. Each source selects at most one operator-owned location with explicit business/inventory applicability evidence. Current revision, active-site eligibility and source authority are required; clear remains possible after retirement. Responses are `no-store`.
- Added private `/api/v1/me/addresses` create/list/get/replace/delete routes with server-generated `uaddr_` IDs, owner-scoped `Idempotency-Key` creation and CAS replacement/deletion. Ordinary reads expose resolution status, permitted derived geography and attribution. Unique compatible premises results may resolve automatically; uncertain inputs remain saved and editable.
- Added GET/PUT `/api/v1/me/browsing-destination` with CAS choices `NONE`, `ADDRESS` or `COUNTRY_POSTAL`. Deleting the selected address clears the preference. Address/preference routes require a current unsuspended owner and corresponding delegated user scope; all responses are `no-store`. They do not implicitly supply listing-search origins.

## 2026-10-10 — Historical ProductListing price display (#2018)

- `GET /api/v1/product-listings/{productListingId}/history` accepts optional `currency`. Omission preserves the existing response. Monetary discovery prices/estimates and both sides of price/estimate changes can include additive `display` values with the requested currency, minor-unit amount, `fxRateId` and `capturedAt`.
- Each entry uses the latest persisted FX snapshot at or before its timestamp, with HalfUp rounding (JPY/KRW: 0 decimals; others: 2). Source values remain unchanged. Missing snapshots or required historical quotes omit that value's `display` while still returning `200`; consumers fall back to labelled source values. `ON_REQUEST` and null values have no projection. Current/later rates are never substituted.
- Unsupported currency returns `400 BAD_QUERY_PARAMETER_VALUE`. Anonymous success keeps its 300-second shared cache, with currency variants in the edge cache key; credential-bearing responses and errors stay `private, no-store`.

## 2026-10-09 — Additional supported currencies (#1578)

- Currency fields now accept `SEK`, `DKK`, `NOK`, `KRW`, `INR`, `TWD`, `HUF`, `RON`, `MXN`, and `THB`, including user preferences, listing-source configuration, listing prices, and search filters. `KRW` amounts use zero decimal places; the other additions use two ISO 4217 minor-unit decimal places.

## 2026-10-09 — Delegated credential scope coverage (#1993)

- Admin Auction create/update require `auctions:write`; Party reads/writes require `parties:read`/`parties:write`; private ListingSource reads and admin writes require `listing-sources:read`/`listing-sources:write`; the admin overview requires `admin-overview:read`.
- PartnershipApplication reads (own and admin) require `partnership-applications:read`; submission, withdrawal, review and decisions require `partnership-applications:write`. Admin Partnership reads and mutations require `partnerships:read` and `partnerships:write` respectively.
- Private notification reads require `notifications:read`; seen-state updates and deletion require `notifications:write`. SearchFilter and match reads now require `search-filters:read`; writes still require `search-filters:write`. A write scope does not imply read access.
- These scopes are accepted by access-token and OAuth flows. Missing delegated scopes return `403 FORBIDDEN` before protected work. Admin roles and ownership checks still apply. Cognito callers keep their existing authorization policy. Existing credentials and OAuth grants are not broadened automatically; explicitly grant the required scopes. Apply the credential registry migration before issuing credentials with new scopes.

## 2026-10-09 — Auction admin search and public schedule ordering (#1991)

- Added canonical access-token/OAuth scope `auctions:read`. Both admin Auction GET endpoints now require it for delegated tokens, in addition to administrator authority; missing capability returns `403 FORBIDDEN`. Cognito authorization, admin create/update, and public reads are unchanged. Existing token and OAuth grants are not broadened automatically; grant the scope explicitly where needed.
- Added admin-only `GET /api/v1/admin/auctions` with `query`, `listingSourceId`, `sourceAuctionId`, `format`, `reportedStatus`, `sort`, `order`, `size`, and opaque `searchAfter`. It returns complete `AuctionAdminData` rows regardless of status or listing visibility; `listingSourceId` plus `sourceAuctionId` resolves create conflicts. NUL-containing search text and cursor name keys are rejected with `400 BAD_QUERY_PARAMETER_VALUE`. Results and errors are `no-store`.
- Public `GET /api/v1/auctions` now accepts `sort=created|scheduled` and `order=asc|desc`. The default remains newest-created-first and preserves legacy cursors; scheduled sorting requires `timeRole`, defaults to ascending, sorts missing instants last without a window, and scopes its cursor to sort/order. Anonymous cache policy remains unchanged.

## 2026-10-09 — Stable ProductListing title reads

- ProductListing titles preserve truncation ellipses across normalization and persistence. Removing sentence-final punctuation also removes exposed outer whitespace.
- Details and history can read the bounded trailing-whitespace titles emitted by the earlier constructor. History payloads, public IDs and slugs are preserved; response shapes are unchanged.

## 2026-10-09 — Consistent profile-name normalization (#1984)

- Profile-name JSON input now uses the existing `FirstName`/`LastName` constructors. Names are consistently truncated to 64 Unicode characters before persistence; the documented maximum and wire shape are unchanged.

## 2026-10-08 — Newsletter confirmation template failures

- Temporary failures fetching a confirmation email template now return `503 NEWSLETTER_TEMPORARILY_UNAVAILABLE`. Missing or invalid templates remain `500 NEWSLETTER_INTERNAL_ERROR`; no SES send occurs when template preparation fails.

## 2026-10-07 — Newsletter double opt-in API (#1945)

- `PUT /api/v1/newsletter-subscriptions` always requests double opt-in, including for an authenticated user's exact account email. Optional bearer authentication supplies profile fallback only; invalid supplied credentials return 401. New and rate-suppressed requests return empty `204` with `Cache-Control: no-store`, without revealing account or pending state. The endpoint no longer writes directly to Loops.
- Added anonymous `POST /api/v1/newsletter-subscriptions/confirm` with exactly `{"token":"..."}`. It returns empty `204` after the confirmation, consent-state, and asynchronous Loops intent transaction commits; retained confirmed-token replay is idempotent. GET does not confirm consent, and success does not mean Loops accepted the later update.
- These small JSON bodies are limited to 8 KiB and confirmation tokens to 512 bytes; oversized requests, including those rejected at the shared transport limit, return `400 BAD_BODY_VALUE`. Invalid proof uses one generic `400 NEWSLETTER_CONFIRMATION_INVALID`; temporary persistence failures, SES throttling/limits, and ambiguous SES acceptance return `503 NEWSLETTER_TEMPORARILY_UNAVAILABLE`; permanent definite SES rejection and other internal failures return `500 NEWSLETTER_INTERNAL_ERROR`. Results are `no-store` and errors omit email, token, and provider details.

## 2026-10-07 — Signed Loops preference webhook (#1948)

- Added anonymous `POST /api/v1/webhooks/loops`; it requires valid `webhook-id`, `webhook-timestamp`, and `webhook-signature` proof over the exact request bytes, with no Aura bearer. The body limit is 64 KiB and the processing budget is 10 seconds.
- `204` acknowledges only a committed C13 receipt/application, identical duplicate, or safely ignored verified event. Invalid proof returns `401 LOOPS_WEBHOOK_UNAUTHORIZED`; malformed selected body/event returns `400 LOOPS_WEBHOOK_INVALID_BODY`; delivery identity conflict returns `409 LOOPS_WEBHOOK_CONFLICT`; oversized body returns `413 LOOPS_WEBHOOK_PAYLOAD_TOO_LARGE`; internal configuration failure returns `500 LOOPS_WEBHOOK_INTERNAL_ERROR`; and retryable provider/database/deadline failures return `503 LOOPS_WEBHOOK_TEMPORARILY_UNAVAILABLE`. Responses are `no-store`.

## 2026-10-07 — Own access-token request and response DTOs (#1965)

- `POST /api/v1/me/access-tokens` requires `name` and `scopes` (including `[]`), accepts optional `expires`, and returns only `userId`, `accessTokenId`, and the one-time plaintext `accessToken`. The create response is `Cache-Control: no-store`.
- Own list/get/update responses use `userId`, `accessTokenId`, `name`, `scopes`, `origin`, and optional `expires`. They never return plaintext or masked token values.

## 2026-10-05 — Remove saved-search match explanations (#1847)

- Removed `matchReason` from ProductListing user-state responses and `enhancedMatchReason` from saved-search match records. Match feedback is unchanged; classifier scores and generated explanations are not persisted or returned.

## 2026-10-05 — Read-only current email marketing consent (#1935)

- Added `marketingEmailConsent` to authenticated own-account and admin user detail reads. The field reports the current email-marketing grant and cannot be changed through account PATCH.

## 2026-10-03 — Partner-managed provider ingestion configuration (#1929)

- Added idempotent provider-specific `PUT /api/v1/listing-sources/{listingSourceId}/ingestion-configurations/woocommerce` and `/shopify` endpoints. They atomically enable or fully replace only that provider configuration and return bodyless `201` for first enable or `204` for replacement/no-op, always with `Cache-Control: no-store`.
- Both routes require Partnership write access to the ListingSource. Cognito users use their normal authenticated identity; delegated Aura access tokens also require `listing-sources:write`. Integrations that also submit ProductListings need both `listing-sources:write` and `product-listings:write`.
- WooCommerce `webhookSecret` is required, nonblank, write-only, preserved exactly for HMAC verification and never returned. Currency/language are optional and omitted or `null` values clear them. Shopify `domain` remains validated and unique.
- Admin ListingSource create and configuration replacement carry `webhookSecret` inside the WooCommerce ingestion configuration object. The previous top-level `woocommerceWebhookSecret` field is removed. During admin PATCH, omitting the nested secret preserves the existing secret; supplying a string rotates it, while `null` is invalid.

## 2026-10-02 — Secret-free OAuth consent metadata read (#1926)

- Added `GET /api/v1/oauth/clients/{clientId}` for signed-in users to read persisted OAuth registration metadata before consent. It requires a Cognito access JWT (`BearerAuth`) and does not require the ADMIN role, client ownership, an existing client token, or a source partnership; Aura opaque tokens and Cognito ID tokens are rejected.
- The response uses the dedicated `OAuthClientConsentMetadataData` schema with the canonical OAuthClient ID, registration URLs, exact registered redirect URIs, and allowed scope enum. It never includes client secrets, hashes, timestamps, or admin/audit fields; an empty allowed-scope set is returned as `[]`.
- Success and errors return `Cache-Control: no-store`. The route remains behind the generic CloudFront `CachingDisabled` API behavior. This metadata read does not grant consent or issue codes or tokens; `/oauth/authorize` continues to validate redirects, scopes, and S256 PKCE.

## 2026-10-01 — Selective anonymous discovery caching (#1827)

- Enabled shared CloudFront caching only for the ten reviewed anonymous discovery GET representations: ListingSource search/detail (300 s), Auction directory/detail/catalogue (60 s), ProductListing search (60 s), detail by ID/slug (120 s), history (300 s), and Ready similar results (300 s). Only successful anonymous `200` responses are shared. Cache-enabled discovery requests carrying `Authorization`, unmarked responses without an explicit `no-store` directive, and unapproved cache directives fail closed to `private, no-store`. Unrelated handlers that already explicitly return `no-store` retain that exact header contract and remain behind `CachingDisabled`.
- The pay-as-you-go custom cache key varies on `Authorization`, `Origin`, `Host`, and all query strings, with no cookies. The default and generic `/api/*` behaviors remain caching-disabled; OPTIONS is not cached. Cognito/Aura multi-auth continues to be validated in Axum without edge token parsing or authorizer changes.
- Anonymous shared responses use `Cache-Control: public, max-age=0, s-maxage=<route TTL>, stale-if-error=0` with the TTLs listed above. No positive stale window or `stale-while-revalidate` is used; `stale-if-error=0` prevents expired successful objects from being served when the origin is unavailable or returns 5xx.
- The cache-enabled behaviors remove `X-Request-Id` and `X-Correlation-Id` from viewer responses so shared objects do not replay origin request IDs. CloudFront error caching minimum TTL is zero for the configured API error statuses.

## 2026-10-01 — Collection response sizes (#1906)

- Collection response `size` now reports the number of items in the returned `items` array, including `0` for an empty page. The `size` query parameter still controls the requested page limit.

## 2026-10-01 — Ignore WooCommerce webhook descriptions (#1920)

- WooCommerce `description` and `short_description` remain accepted provider fields but no longer update Aura's canonical product description and are omitted from persisted raw source evidence. The provider-receipt evidence digest is based on that sanitized payload; HMAC verification continues to use the exact untouched request bytes.

## 2026-10-01 — Optional partner product-listing create text (#1916)

- Partner `CreateProductListingData` no longer requires `title` or `description`; both may be omitted or sent as `null`, in line with upsert, service commands, and the ProductListing domain model. Sync and async create share this contract.

## 2026-09-30 — Versioned health and readiness probes (#1907)

- Moved the anonymous main API probes to `GET /api/v1/health` and `GET /api/v1/ready`; removed the old `/health` and `/ready` paths. Health remains liveness-only and returns `200` with `ok\n`.
- Readiness retains its PostgreSQL and OpenSearch checks and returns `204` when ready or `503` when a dependency fails or the check times out. Responses do not expose sensitive readiness diagnostics.

## 2026-09-29 — Async partner idempotency header validation (R2)

- Async POST/PATCH/PUT/DELETE now reject a supplied `Idempotency-Key` containing a comma, including comma-joined HTTP API v2 header values, with request-level `400 BAD_HEADER_VALUE` before publication. Native duplicate headers remain invalid. The accepted grammar is 1–128 visible ASCII bytes excluding comma (`^[\x21-\x2B\x2D-\x7E]{1,128}$`); omitted keys are still generated for evaluated submissions.

## 2026-09-29 — WooCommerce webhook shared-queue admission (#1865)

- `POST /api/v1/webhooks/woocommerce/{listingSourceId}` keeps required partner bearer/capability checks, source configuration lookup, and WooCommerce HMAC over the exact untouched request bytes. Authorized ignored create/update statuses remain bodyless no-op `204` without queue submission or provider receipt, after an immediate partner/source grant check. Mapped commands check the current partner/source grant in the consumer. For mapped observations, bodyless `204` means **confirmed admission** of one `CAPTURE_RAW` command to the shared ProductListing FIFO, not raw capture or canonical completion.
- Removed immediate capture/receipt/source-order `409` responses in favor of downstream consumer failure/retry/DLQ handling. Failed, oversized, unconfirmed, or not-attempted queue admission is not acknowledged (`413`, `503`, or `500` as appropriate); a lost send reply can still mean queued work. Preserve the signed request and delivery identity on retry, and inspect FIFO/receipts before redrive. The shared consumer commits raw evidence and its command receipt later; this is not a distributed transaction with the HTTP acknowledgment.
- CDK already configures the API Lambda with the stage-local shared FIFO URL and source-ARN-only `sqs:SendMessage` permission, so no infrastructure change is required. The API and WooCommerce service now use the existing shared publisher; deploy the shared resources and compatible consumer before the API producer cutover. Source changes do not prove live deployment.

## 2026-09-29 — Async partner product-listing withdrawal front door (#1863)

- Added `DELETE /api/v1/listing-sources/{listingSourceId}/product-listings/async` to the exact Gateway route catalog with the same Partner application-bearer policy and unmodified request-body forwarding as async POST/PATCH/PUT. Axum submits individual WITHDRAW intents through the shared async admission use case; synchronous DELETE remains unchanged.
- Documented the synchronous DELETE `WithdrawProductListingData` array as the async request and reused the shared async admission report, `Idempotency-Key` header, and `202`/`400`/`401`/`403`/`413`/`500`/`503` rules. Partial admission may leave some listings unwithdrawn; `202` confirms queue custody only, not completed withdrawal or immediate search removal. Retry transport-uncertain batches unchanged with the same key and original indices; correct definitely invalid items separately with a new key.

## 2026-09-29 — Async partner product-listing upsert (#1862)

- Added `PUT /api/v1/listing-sources/{listingSourceId}/product-listings/async` to the exact API Gateway route catalog with the Partner application-bearer policy. The synchronous PUT remains unchanged.
- Documented the synchronous `UpsertProductListingData` request items and the shared async admission report, `Idempotency-Key`, error envelope, and `202`/`400`/`401`/`403`/`413`/`500`/`503` rules. `202` confirms queue admission, not an applied upsert; retry uncertain batches unchanged with the same key, and correct definitely invalid items separately with a new key. The PUT handler uses the existing synchronous upsert item converter without changing synchronous PUT.

## 2026-09-29 — Async partner product-listing update (documentation target, #1861)

- Documented `PATCH /api/v1/listing-sources/{listingSourceId}/product-listings/async` separately from unchanged synchronous PATCH, reusing its `UpdateProductListingData` item contract and the async POST admission report, idempotency header, error envelope, and `202`/`400`/`401`/`403`/`413`/`500`/`503` status rules. Invalid patch items can fail independently; listing/Auction existence, partnership and business conflicts are decided downstream, not on admission.
- Added a partial-admission update example and unchanged-whole-batch retry guidance: keep the same key and original indices after transport uncertainty; correct definitely invalid items separately under a new key. `202` confirms queue admission, not an applied update or a status resource. This is a documentation target only; the async PATCH route and infrastructure are not enabled by this entry.

## 2026-09-29 — Async partner product-listing create (documentation target, #1860)

- Documented `POST /api/v1/listing-sources/{listingSourceId}/product-listings/async` separately from the unchanged synchronous create route. It accepts the same array of create items (up to 100), evaluates valid siblings independently, and reports confirmed queue admission with `submissionId`, `acceptedCount`, and ordered original-index item failures rather than created listing IDs.
- Documented `202` on partial or empty-batch admission, evaluated batch reports on zero-accepted `400`/`413`/`500`/`503`, and the existing `ApiError` envelope for pre-evaluation failures. An optional `Idempotency-Key` is echoed on evaluated reports; transport retries require the same key and unchanged ordered batch. Definitely invalid corrections require a new-key request. Same-group FIFO successors wait for unresolved predecessors; unrelated groups may proceed.
- Specified the front-door route authorization and CORS request/response header requirements. These are documentation-only changes; the route and infrastructure are not enabled by this entry.
