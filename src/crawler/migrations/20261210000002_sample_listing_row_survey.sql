-- What a URL-pattern candidate's listing-row rule read on the page a sample URL led to, when the
-- console fetched it as a redirect probe: the rule with its survey of the page's rows and keys,
-- the approval guard's evidence for a rule an agent wrote (#3272,
-- docs/crawler/extraction-and-review.md#listing-rows). NULL where no fetch read a rule.
ALTER TABLE crawler_review_urls
    ADD COLUMN listing_row_survey JSONB;
