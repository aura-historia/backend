/// How many events of one kind happened in each window before a reference time: the read, or
/// a stored calculation's `as_of`. Windows count hours, so the session time zone never shifts
/// them, and each window contains the shorter ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminWindowCounts {
    /// The 24 hours before the reference time.
    pub last_24_hours: u64,
    /// The 168 hours before the reference time.
    pub last_7_days: u64,
    /// The 720 hours before the reference time.
    pub last_30_days: u64,
}
