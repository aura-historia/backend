pub const PAGE_ROLE_PRIMARY: &str = "PRIMARY";
pub const PAGE_ROLE_SEED: &str = "SEED";
pub const PAGE_ROLE_TRIGGERING_GENERATION_PAGE: &str = "TRIGGERING_GENERATION_PAGE";
/// A page of the ListingSource a reviewer added to test the candidate beyond its seed pages.
pub const PAGE_ROLE_REVIEWER_ADDED: &str = "REVIEWER_ADDED";
/// A page of the ListingSource that failed every cached schema while the review was pending and
/// waits for its approval.
pub const PAGE_ROLE_WAITING_PAGE: &str = "WAITING_PAGE";
/// The roles of the review pages that rejecting their review gives no verdict on: reviewer-added
/// and waiting pages only test the candidate. Every other page opened the review.
pub const ROLES_NO_REJECTION_JUDGES: [&str; 2] = [PAGE_ROLE_REVIEWER_ADDED, PAGE_ROLE_WAITING_PAGE];
/// A page of the ListingSource a candidate evaluation fetched by its URL next to the review pages,
/// without adding it to the review; it is never stored.
pub const PAGE_ROLE_EVALUATED_URL: &str = "EVALUATED_URL";
