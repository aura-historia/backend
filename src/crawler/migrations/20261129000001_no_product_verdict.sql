-- The scraper's verdict that a URL whose listing was never captured answers a page with no
-- product, such as an empty document (#3168): until this time the spider and a URL-pattern approval keep the URL `other`, as they keep
-- a rejected page, so a crawl does not store it as a product URL again and the scraper does not
-- fetch it every crawl. Once it passes, the next crawl stores the URL by the pattern again and the
-- scraper checks it once more, which renews the verdict or captures a product the shop now serves
-- (docs/crawler/extraction-and-review.md, empty documents and placeholder pages).
ALTER TABLE listing_source_urls ADD COLUMN no_product_until TIMESTAMPTZ;
