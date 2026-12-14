-- The product page selector of a ListingSource's live product URL pattern: a CSS selector that
-- matches exactly one element of each product page and none of the shop's other pages, for a shop whose
-- product, category and information pages share one URL shape and whose product pages carry no
-- product markup, such as a WordPress site whose items are posts (#3272). The scraper keeps only
-- the pages it takes that the selector matches; it classifies no URL. A selector exists only with
-- a pattern, and a pattern tells its product pages apart one way: by markup, by a selector or by
-- listing rows (docs/crawler/extraction-and-review.md#product-page-selector).
ALTER TABLE listing_sources
    ADD COLUMN url_pattern_product_page_selector TEXT,
    ADD CONSTRAINT listing_sources_url_pattern_product_page_selector_check CHECK (
        url_pattern_product_page_selector IS NULL
        OR (
            url_pattern_state = 'MATCHED'
            AND NOT url_pattern_requires_product_markup
            AND url_pattern_listing_rows IS NULL
        )
    );

-- How many elements of the page a sample URL led to a URL-pattern candidate's product page
-- selector matched, counted up to two, when the console fetched it as a redirect probe:
-- `{ "selector": <css>, "elements": 0 | 1 | 2 }`, the approval guard's evidence for a selector an
-- agent wrote. NULL where no fetch read a selector.
ALTER TABLE crawler_review_urls
    ADD COLUMN product_page_selector_survey JSONB;
