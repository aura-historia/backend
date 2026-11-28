-- When the spider last covered a ListingSource completely: a full crawl that ran out of links to
-- follow, neither cut short by its time budget nor bounded by its page budget. `last_crawled`
-- records every full crawl that reached its bounds, the page budget included, and schedules the
-- next one; this column only answers how many sources were crawled completely
-- (docs/crawler/operations.md, review service).
ALTER TABLE listing_sources ADD COLUMN last_complete_crawl_at TIMESTAMPTZ;

-- The crawler did not record the page-budget case apart before, and an incremental run records
-- `COMPLETED` too. A source counts its last full crawl as complete only when its latest run was
-- that full crawl and completed: the run ended (`last_crawl_run_at`) within the hour after the
-- full crawl was recorded (`last_crawled`), whereas the next incremental run starts a day after.
-- Every other source counts from its next complete full crawl, at most a week away.
UPDATE listing_sources
SET last_complete_crawl_at = last_crawled
WHERE last_crawl_outcome = 'COMPLETED'
  AND last_crawl_run_at >= last_crawled
  AND last_crawl_run_at < last_crawled + INTERVAL '1 hour';
