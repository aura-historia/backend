-- Advertised inventory may be asserted at the subdivision or country of the selected site
-- instead of at the site itself (docs/geography.md, "ListingSource location defaults").
-- Site granularity stays stored by omission, so existing rows keep their one representation.
ALTER TABLE listing_source_location_defaults
    DROP CONSTRAINT listing_source_location_defaults_inventory_evidence_check,
    ADD CONSTRAINT listing_source_location_defaults_inventory_evidence_check CHECK (
        inventory_evidence IS NULL OR (
            jsonb_typeof(inventory_evidence) = 'object'
            AND inventory_evidence ?& ARRAY['reference','scope']
            AND jsonb_typeof(inventory_evidence->'scope') = 'string'
            AND jsonb_typeof(inventory_evidence->'reference') = 'string'
            AND inventory_evidence->>'scope' = 'ADVERTISED_INVENTORY'
            AND (NOT inventory_evidence ? 'granularity'
                 OR (jsonb_typeof(inventory_evidence->'granularity') = 'string'
                     AND inventory_evidence->>'granularity' IN ('SUBDIVISION','COUNTRY')))
            AND inventory_evidence - 'reference' - 'scope' - 'granularity' = '{}'::jsonb
        )
    );
