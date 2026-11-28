-- A user's own Party-location management context finds the explicit grants held by that user;
-- the primary key leads with the Party (docs/geography.md#authorization-and-public-geography).
CREATE INDEX party_location_management_grants_user_idx
    ON party_location_management_grants (user_id);
