/// Distribution of a count over the members of a group, such as listings per source; all zero
/// for a group without members. `median` and `p90` interpolate between members.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AdminCountDistribution {
    pub mean: f64,
    pub median: f64,
    pub p90: f64,
    pub max: u64,
}
