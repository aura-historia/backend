-- What the pages of each URL shape led a ListingSource's crawls to: how many visited pages of the
-- shape were judged and how many of them linked a product page the source did not store and the
-- crawl had not found before. A crawl visits the URLs of a shape whose pages lead to no new product
-- page, such as a crawler trap's, only once nothing else is left, and completes without them
-- (docs/crawler/scheduling-and-retries.md, unproductive URL shapes). The counts are a moving window:
-- each crawl adds its own, and a sum past twice a bounded number of pages is scaled down to it, so
-- recent crawls weigh most. Rows no crawl updated for a while are deleted. A page is judged by the
-- product pattern the crawl ran with, so a row holds the yield under one pattern, which a crawl under
-- another one replaces and does not read.
CREATE TABLE listing_source_crawl_url_shapes (
    listing_source_id UUID NOT NULL REFERENCES listing_sources(listing_source_id) ON DELETE CASCADE,
    shape             TEXT NOT NULL,
    product_pattern   TEXT NOT NULL,
    pages_visited     INT NOT NULL,
    productive_pages  INT NOT NULL,
    updated           TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (char_length(shape) > 0),
    CHECK (char_length(product_pattern) > 0),
    CHECK (pages_visited > 0),
    CHECK (productive_pages >= 0 AND productive_pages <= pages_visited),
    PRIMARY KEY (listing_source_id, shape)
);
