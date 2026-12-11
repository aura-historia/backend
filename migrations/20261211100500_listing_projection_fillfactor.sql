-- Leave room on each page so an update that changes no indexed column stays on its page
-- (a HOT update) and writes no index entries. Applies to pages written from now on.
ALTER TABLE product_listings SET (fillfactor = 85);
ALTER TABLE product_listing_shipping SET (fillfactor = 85);
ALTER TABLE product_listing_geographies SET (fillfactor = 85);
