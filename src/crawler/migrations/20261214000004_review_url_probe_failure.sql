-- When the console's latest fetch of a sample URL as a redirect probe failed, such as an error
-- answer or a bot challenge, on the sample rows that stand for the URL; a fetch that outlasted the
-- console's deadline records nothing. The approval guard tells a probe that failed from one still
-- queued by it, so it waits for the one and judges without the other; under a product page
-- selector the console fetches a failed URL again once the failure is an hour old
-- (docs/crawler/extraction-and-review.md#approval-guard).
ALTER TABLE crawler_review_urls
    ADD COLUMN redirect_probe_failed TIMESTAMPTZ;
