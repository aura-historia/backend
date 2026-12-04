-- The admin overviews' history: the figures of each closed UTC day, recorded once shortly after
-- the day ended by `ops backend-cleanup`. Unlike the stored calculations this is not
-- rebuildable: past levels such as active users or active saved searches cannot be derived
-- again from current state. A day no run recorded stays missing; the history starts empty.
--
-- Levels are counted at `as_of`. Flows count what was created within the day and still existed
-- at `as_of`. ProductListing counts follow the live overview: exact below an estimated 100,000
-- listings, from planner statistics above, with a lifecycle split that adds up to the total
-- either way; the coverage shares are measured on every active listing or a stable sample of
-- them. Match
-- feedback covers the matches created in the 720 hours before the day ended. The matching run
-- is the latest one whose window ended within the day, with its status at `as_of`.
CREATE TABLE admin_daily_statistics (
    day date PRIMARY KEY,
    as_of timestamptz NOT NULL,
    users bigint NOT NULL,
    free_users bigint NOT NULL,
    pro_users bigint NOT NULL,
    ultimate_users bigint NOT NULL,
    suspended_users bigint NOT NULL,
    signups bigint NOT NULL,
    account_deletions bigint NOT NULL,
    active_users_today bigint NOT NULL,
    active_users_last_7_days bigint NOT NULL,
    active_users_last_30_days bigint NOT NULL,
    free_active_users_today bigint NOT NULL,
    free_active_users_last_7_days bigint NOT NULL,
    free_active_users_last_30_days bigint NOT NULL,
    pro_active_users_today bigint NOT NULL,
    pro_active_users_last_7_days bigint NOT NULL,
    pro_active_users_last_30_days bigint NOT NULL,
    ultimate_active_users_today bigint NOT NULL,
    ultimate_active_users_last_7_days bigint NOT NULL,
    ultimate_active_users_last_30_days bigint NOT NULL,
    users_with_marketing_consent bigint NOT NULL,
    marketing_consent_granted bigint NOT NULL,
    marketing_consent_withdrawn bigint NOT NULL,
    users_with_active_search_filter bigint NOT NULL,
    users_with_active_watchlist bigint NOT NULL,
    users_with_integration bigint NOT NULL,
    users_with_integration_used_last_7_days bigint NOT NULL,
    search_filters bigint NOT NULL,
    active_search_filters bigint NOT NULL,
    inactive_by_user_search_filters bigint NOT NULL,
    inactive_by_restricted_plan_search_filters bigint NOT NULL,
    active_search_filters_with_notifications bigint NOT NULL,
    active_text_only_search_filters bigint NOT NULL,
    active_text_and_one_image_search_filters bigint NOT NULL,
    active_enhanced_text_and_four_images_search_filters bigint NOT NULL,
    search_filters_created bigint NOT NULL,
    search_filter_matches_created bigint NOT NULL,
    positive_match_feedback_last_30_days bigint NOT NULL,
    negative_match_feedback_last_30_days bigint NOT NULL,
    matches_without_feedback_last_30_days bigint NOT NULL,
    matching_run_window_end timestamptz,
    matching_run_status text,
    matching_run_filters bigint NOT NULL,
    matching_run_failed_filters bigint NOT NULL,
    watchlist_entries bigint NOT NULL,
    active_watchlist_entries bigint NOT NULL,
    inactive_by_user_watchlist_entries bigint NOT NULL,
    inactive_by_restricted_plan_watchlist_entries bigint NOT NULL,
    active_watchlist_entries_with_notifications bigint NOT NULL,
    watchlist_entries_created bigint NOT NULL,
    watched_listings bigint NOT NULL,
    watched_active_listings_sold_or_unavailable bigint NOT NULL,
    watchlist_price_changed_alerts bigint NOT NULL,
    watchlist_availability_changed_alerts bigint NOT NULL,
    listing_sources bigint NOT NULL,
    dealer_listing_sources bigint NOT NULL,
    auction_house_listing_sources bigint NOT NULL,
    marketplace_listing_sources bigint NOT NULL,
    auction_platform_listing_sources bigint NOT NULL,
    listing_sources_with_new_listings bigint NOT NULL,
    product_listings bigint NOT NULL,
    active_product_listings bigint NOT NULL,
    withdrawn_product_listings bigint NOT NULL,
    product_listings_created bigint NOT NULL,
    product_listing_measurement text NOT NULL,
    active_listings_with_images float8 NOT NULL,
    active_listings_with_availability float8 NOT NULL,
    active_listings_with_embedding float8 NOT NULL,
    CONSTRAINT admin_daily_statistics_as_of_check CHECK (
        as_of >= (day + 1)::timestamp AT TIME ZONE 'UTC'
    ),
    CONSTRAINT admin_daily_statistics_users_check CHECK (
        LEAST(
            free_users, pro_users, ultimate_users, suspended_users, signups, account_deletions,
            free_active_users_today, pro_active_users_today, ultimate_active_users_today,
            marketing_consent_granted, marketing_consent_withdrawn,
            users_with_active_search_filter, users_with_active_watchlist,
            users_with_integration_used_last_7_days
        ) >= 0
        AND free_users + pro_users + ultimate_users = users
        AND GREATEST(suspended_users, signups, users_with_marketing_consent,
                     users_with_active_search_filter, users_with_active_watchlist,
                     users_with_integration) <= users
        AND marketing_consent_granted <= users_with_marketing_consent
        AND users_with_integration_used_last_7_days <= users_with_integration
    ),
    CONSTRAINT admin_daily_statistics_active_users_check CHECK (
        free_active_users_today <= free_active_users_last_7_days
        AND free_active_users_last_7_days <= free_active_users_last_30_days
        AND pro_active_users_today <= pro_active_users_last_7_days
        AND pro_active_users_last_7_days <= pro_active_users_last_30_days
        AND ultimate_active_users_today <= ultimate_active_users_last_7_days
        AND ultimate_active_users_last_7_days <= ultimate_active_users_last_30_days
        AND free_active_users_today + pro_active_users_today + ultimate_active_users_today
            = active_users_today
        AND free_active_users_last_7_days + pro_active_users_last_7_days
            + ultimate_active_users_last_7_days = active_users_last_7_days
        AND free_active_users_last_30_days + pro_active_users_last_30_days
            + ultimate_active_users_last_30_days = active_users_last_30_days
        AND active_users_last_30_days <= users
    ),
    CONSTRAINT admin_daily_statistics_search_filters_check CHECK (
        LEAST(
            active_search_filters, inactive_by_user_search_filters,
            inactive_by_restricted_plan_search_filters, active_search_filters_with_notifications,
            active_text_only_search_filters, active_text_and_one_image_search_filters,
            active_enhanced_text_and_four_images_search_filters, search_filters_created,
            search_filter_matches_created, positive_match_feedback_last_30_days,
            negative_match_feedback_last_30_days, matches_without_feedback_last_30_days
        ) >= 0
        AND active_search_filters + inactive_by_user_search_filters
            + inactive_by_restricted_plan_search_filters = search_filters
        AND active_text_only_search_filters + active_text_and_one_image_search_filters
            + active_enhanced_text_and_four_images_search_filters = active_search_filters
        AND active_search_filters_with_notifications <= active_search_filters
        AND search_filters_created <= search_filters
        AND search_filter_matches_created <= positive_match_feedback_last_30_days
            + negative_match_feedback_last_30_days + matches_without_feedback_last_30_days
    ),
    CONSTRAINT admin_daily_statistics_matching_run_check CHECK (
        (matching_run_window_end IS NULL) = (matching_run_status IS NULL)
        AND (matching_run_status IS NULL
             OR matching_run_status IN ('RUNNING', 'COMPLETED', 'INTERRUPTED'))
        AND (matching_run_window_end IS NOT NULL OR matching_run_filters = 0)
        AND matching_run_failed_filters BETWEEN 0 AND matching_run_filters
    ),
    CONSTRAINT admin_daily_statistics_watchlist_check CHECK (
        LEAST(
            active_watchlist_entries, inactive_by_user_watchlist_entries,
            inactive_by_restricted_plan_watchlist_entries,
            active_watchlist_entries_with_notifications, watchlist_entries_created,
            watched_active_listings_sold_or_unavailable, watchlist_price_changed_alerts,
            watchlist_availability_changed_alerts
        ) >= 0
        AND active_watchlist_entries + inactive_by_user_watchlist_entries
            + inactive_by_restricted_plan_watchlist_entries = watchlist_entries
        AND active_watchlist_entries_with_notifications <= active_watchlist_entries
        AND watchlist_entries_created <= watchlist_entries
        AND watched_active_listings_sold_or_unavailable <= watched_listings
        AND watched_listings <= active_watchlist_entries
    ),
    CONSTRAINT admin_daily_statistics_listing_sources_check CHECK (
        LEAST(
            dealer_listing_sources, auction_house_listing_sources, marketplace_listing_sources,
            auction_platform_listing_sources, listing_sources_with_new_listings
        ) >= 0
        AND dealer_listing_sources + auction_house_listing_sources + marketplace_listing_sources
            + auction_platform_listing_sources = listing_sources
        AND listing_sources_with_new_listings <= listing_sources
    ),
    CONSTRAINT admin_daily_statistics_product_listings_check CHECK (
        LEAST(active_product_listings, withdrawn_product_listings, product_listings_created) >= 0
        AND active_product_listings + withdrawn_product_listings = product_listings
        AND product_listing_measurement IN ('EXACT', 'SAMPLE')
        AND active_listings_with_images BETWEEN 0 AND 1
        AND active_listings_with_availability BETWEEN 0 AND 1
        AND active_listings_with_embedding BETWEEN 0 AND 1
    )
);
