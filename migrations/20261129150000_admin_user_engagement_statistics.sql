-- The admin saved-search and watchlist overviews read saved-search match and watchlist alert
-- statistics from this stored calculation instead of scanning those growing tables on each
-- request. `ops backend-cleanup` recalculates it about every six hours. It is rebuildable read
-- state derived from search_filter_matches, search_filters and notifications: a
-- recalculation replaces the one row, which exists once the first calculation committed.
--
-- Windows count the 24, 168 and 720 hours before `as_of`, over the matches and notifications
-- kept at `as_of`: rows deleted earlier, with their saved search, listing or account or by the
-- user, are not counted. The per-filter match distribution
-- covers the saved searches active at `as_of`, including those without matches, and is NULL
-- exactly when none was active. Feedback counts the matches created in the 720 hours before
-- `as_of`, by the matching evidence policy of their saved search at `as_of`.
CREATE TABLE admin_user_engagement_statistics (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    as_of timestamptz NOT NULL,
    search_filter_matches bigint NOT NULL,
    search_filter_matches_last_24_hours bigint NOT NULL,
    search_filter_matches_last_7_days bigint NOT NULL,
    search_filter_matches_last_30_days bigint NOT NULL,
    active_search_filters bigint NOT NULL,
    matches_per_active_search_filter_mean float8,
    matches_per_active_search_filter_median float8,
    matches_per_active_search_filter_p90 float8,
    matches_per_active_search_filter_max bigint,
    active_search_filters_without_matches_last_30_days bigint NOT NULL,
    text_only_positive_feedback bigint NOT NULL,
    text_only_negative_feedback bigint NOT NULL,
    text_only_without_feedback bigint NOT NULL,
    text_and_one_image_positive_feedback bigint NOT NULL,
    text_and_one_image_negative_feedback bigint NOT NULL,
    text_and_one_image_without_feedback bigint NOT NULL,
    enhanced_text_and_four_images_positive_feedback bigint NOT NULL,
    enhanced_text_and_four_images_negative_feedback bigint NOT NULL,
    enhanced_text_and_four_images_without_feedback bigint NOT NULL,
    watchlist_price_changed_last_24_hours bigint NOT NULL,
    watchlist_price_changed_last_7_days bigint NOT NULL,
    watchlist_price_changed_last_30_days bigint NOT NULL,
    watchlist_availability_changed_last_24_hours bigint NOT NULL,
    watchlist_availability_changed_last_7_days bigint NOT NULL,
    watchlist_availability_changed_last_30_days bigint NOT NULL,
    CONSTRAINT admin_user_engagement_statistics_match_windows_check CHECK (
        search_filter_matches_last_24_hours >= 0
        AND search_filter_matches_last_24_hours <= search_filter_matches_last_7_days
        AND search_filter_matches_last_7_days <= search_filter_matches_last_30_days
        AND search_filter_matches_last_30_days <= search_filter_matches
    ),
    CONSTRAINT admin_user_engagement_statistics_filters_check CHECK (
        active_search_filters >= 0
        AND active_search_filters_without_matches_last_30_days BETWEEN 0 AND active_search_filters
        AND (active_search_filters = 0) = (matches_per_active_search_filter_mean IS NULL)
        AND (active_search_filters = 0) = (matches_per_active_search_filter_median IS NULL)
        AND (active_search_filters = 0) = (matches_per_active_search_filter_p90 IS NULL)
        AND (active_search_filters = 0) = (matches_per_active_search_filter_max IS NULL)
    ),
    CONSTRAINT admin_user_engagement_statistics_feedback_check CHECK (
        LEAST(
            text_only_positive_feedback, text_only_negative_feedback, text_only_without_feedback,
            text_and_one_image_positive_feedback, text_and_one_image_negative_feedback,
            text_and_one_image_without_feedback, enhanced_text_and_four_images_positive_feedback,
            enhanced_text_and_four_images_negative_feedback,
            enhanced_text_and_four_images_without_feedback
        ) >= 0
        AND text_only_positive_feedback + text_only_negative_feedback + text_only_without_feedback
            + text_and_one_image_positive_feedback + text_and_one_image_negative_feedback
            + text_and_one_image_without_feedback + enhanced_text_and_four_images_positive_feedback
            + enhanced_text_and_four_images_negative_feedback
            + enhanced_text_and_four_images_without_feedback
            = search_filter_matches_last_30_days
    ),
    CONSTRAINT admin_user_engagement_statistics_alert_windows_check CHECK (
        watchlist_price_changed_last_24_hours >= 0
        AND watchlist_price_changed_last_24_hours <= watchlist_price_changed_last_7_days
        AND watchlist_price_changed_last_7_days <= watchlist_price_changed_last_30_days
        AND watchlist_availability_changed_last_24_hours >= 0
        AND watchlist_availability_changed_last_24_hours <= watchlist_availability_changed_last_7_days
        AND watchlist_availability_changed_last_7_days <= watchlist_availability_changed_last_30_days
    )
);
