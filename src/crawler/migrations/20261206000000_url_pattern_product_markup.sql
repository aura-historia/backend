-- Whether a ListingSource's live product URL pattern requires product markup: the scraper keeps
-- only the pages it takes whose own structured data describes one product, for a shop whose
-- product, category and information pages share one URL shape (#3272). It classifies no URL. A
-- requirement exists only with a pattern
-- (docs/crawler/extraction-and-review.md#product-markup-requirement).
ALTER TABLE listing_sources
    ADD COLUMN url_pattern_requires_product_markup BOOLEAN NOT NULL DEFAULT FALSE,
    ADD CONSTRAINT listing_sources_url_pattern_product_markup_check CHECK (
        NOT url_pattern_requires_product_markup OR url_pattern_state = 'MATCHED'
    );

-- Whether the page a URL-pattern review's sample URL led to, when the console fetched it to see
-- where it redirects, describes one product by its structured data: the approval guard's evidence
-- that a pattern requiring product markup keeps some pages. NULL where no fetch recorded it.
ALTER TABLE crawler_review_urls
    ADD COLUMN redirect_target_describes_one_product BOOLEAN;
