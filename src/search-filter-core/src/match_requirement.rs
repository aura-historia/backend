//! Hard requirements of a saved search, prepared once per intent text as yes/no checks the
//! match classifier answers for each candidate listing.
//!
//! A holistic "should this match?" judgement enforces stated requirements only softly, so a
//! requirement such as "oil on canvas or wood" is also checked on its own. Requirements are
//! matching state derived from the user's text, like its English translation, and never shown.

use crate::MatchingEvidencePolicy;

/// Where a requirement comes from. The enhanced description is a paid capability: its
/// requirements apply only under an evidence policy that permits the enhanced intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequirementOrigin {
    /// An attribute every base query names, such as a material shared by all alternatives.
    BaseQueries,
    EnhancedDescription,
}

impl RequirementOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BaseQueries => "BASE_QUERIES",
            Self::EnhancedDescription => "ENHANCED_DESCRIPTION",
        }
    }

    pub fn from_code(value: &str) -> Option<Self> {
        match value {
            "BASE_QUERIES" => Some(Self::BaseQueries),
            "ENHANCED_DESCRIPTION" => Some(Self::EnhancedDescription),
            _ => None,
        }
    }
}

/// How much evidence a listing needs to satisfy a requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequirementEvidence {
    /// The listing must state or show it, as for a material, technique or support.
    Stated,
    /// The listing only must not contradict it, as for "an original, not a print", which
    /// dealers rarely state for originals.
    NotContradicted,
}

impl RequirementEvidence {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stated => "STATED",
            Self::NotContradicted => "NOT_CONTRADICTED",
        }
    }

    pub fn from_code(value: &str) -> Option<Self> {
        match value {
            "STATED" => Some(Self::Stated),
            "NOT_CONTRADICTED" => Some(Self::NotContradicted),
            _ => None,
        }
    }
}

/// One English sentence of a requirement, on a single line: every whitespace run, line breaks
/// included, becomes one space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchRequirementText(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MatchRequirementTextError {
    #[error("match requirement text must not be blank")]
    Blank,
    #[error("match requirement text must not exceed {max} bytes", max = MatchRequirementText::MAX_LENGTH)]
    TooLong,
    #[error("match requirement text must not contain control characters")]
    ControlCharacter,
}

impl MatchRequirementText {
    /// Keeps every classifier instruction well below provider limits; requirements are short.
    pub const MAX_LENGTH: usize = 600;
}

impl TryFrom<&str> for MatchRequirementText {
    type Error = MatchRequirementTextError;

    /// Rejects rather than truncates: a shortened requirement would check something else.
    fn try_from(value: &str) -> Result<Self, Self::Error> {
        let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
        if value.is_empty() {
            return Err(MatchRequirementTextError::Blank);
        }
        if value.len() > Self::MAX_LENGTH {
            return Err(MatchRequirementTextError::TooLong);
        }
        if value.chars().any(char::is_control) {
            return Err(MatchRequirementTextError::ControlCharacter);
        }
        Ok(Self(value))
    }
}

impl AsRef<str> for MatchRequirementText {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// A yes/no check about the listed item: the question, what satisfies it and what contradicts
/// it, all in English whatever language the search and the listing are written in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchRequirement {
    origin: RequirementOrigin,
    evidence: RequirementEvidence,
    question: MatchRequirementText,
    satisfied_when: MatchRequirementText,
    contradicted_when: MatchRequirementText,
}

impl MatchRequirement {
    pub fn new(
        origin: RequirementOrigin,
        evidence: RequirementEvidence,
        question: MatchRequirementText,
        satisfied_when: MatchRequirementText,
        contradicted_when: MatchRequirementText,
    ) -> Self {
        Self {
            origin,
            evidence,
            question,
            satisfied_when,
            contradicted_when,
        }
    }

    pub fn origin(&self) -> RequirementOrigin {
        self.origin
    }

    pub fn evidence(&self) -> RequirementEvidence {
        self.evidence
    }

    pub fn question(&self) -> &MatchRequirementText {
        &self.question
    }

    pub fn satisfied_when(&self) -> &MatchRequirementText {
        &self.satisfied_when
    }

    pub fn contradicted_when(&self) -> &MatchRequirementText {
        &self.contradicted_when
    }

    /// Requirements of the enhanced description apply only where its intent is permitted.
    pub fn applies_under(&self, policy: MatchingEvidencePolicy) -> bool {
        match self.origin {
            RequirementOrigin::BaseQueries => true,
            RequirementOrigin::EnhancedDescription => policy.permits_enhanced_intent(),
        }
    }
}

/// The hard requirements of one intent; empty when it states only preferences.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchRequirements(Vec<MatchRequirement>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a search intent has at most {max} match requirements", max = MatchRequirements::MAX)]
pub struct TooManyMatchRequirements;

impl MatchRequirements {
    /// Each requirement is one more classifier question per candidate.
    pub const MAX: usize = 5;

    pub fn new(requirements: Vec<MatchRequirement>) -> Result<Self, TooManyMatchRequirements> {
        if requirements.len() > Self::MAX {
            return Err(TooManyMatchRequirements);
        }
        Ok(Self(requirements))
    }

    pub fn none() -> Self {
        Self::default()
    }

    pub fn as_slice(&self) -> &[MatchRequirement] {
        &self.0
    }

    /// A requirement of an enhanced description the search does not have was made for other
    /// text.
    pub(crate) fn fit(&self, has_enhanced_description: bool) -> bool {
        has_enhanced_description
            || self
                .0
                .iter()
                .all(|requirement| requirement.origin == RequirementOrigin::BaseQueries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> MatchRequirementText {
        MatchRequirementText::try_from(value).unwrap()
    }

    fn requirement(origin: RequirementOrigin) -> MatchRequirement {
        MatchRequirement::new(
            origin,
            RequirementEvidence::Stated,
            text("Is the painting on canvas or wood?"),
            text("It states canvas, panel or wood."),
            text("It states copper, paper or glass."),
        )
    }

    #[test]
    fn should_round_trip_persisted_codes() {
        for origin in [
            RequirementOrigin::BaseQueries,
            RequirementOrigin::EnhancedDescription,
        ] {
            assert_eq!(Some(origin), RequirementOrigin::from_code(origin.as_str()));
        }
        for evidence in [
            RequirementEvidence::Stated,
            RequirementEvidence::NotContradicted,
        ] {
            assert_eq!(
                Some(evidence),
                RequirementEvidence::from_code(evidence.as_str())
            );
        }
        assert_eq!(None, RequirementOrigin::from_code("base_queries"));
        assert_eq!(None, RequirementEvidence::from_code("UNSTATED"));
    }

    #[test]
    fn should_keep_text_on_one_line_and_reject_what_it_cannot_send_unchanged() {
        assert_eq!(
            "Is it silver? It states 925 or 950.",
            MatchRequirementText::try_from("  Is it silver?\n\tIt states  925 or 950. ")
                .unwrap()
                .as_ref()
        );
        for (value, error) in [
            (" \n ", MatchRequirementTextError::Blank),
            (
                &"x".repeat(MatchRequirementText::MAX_LENGTH + 1),
                MatchRequirementTextError::TooLong,
            ),
            (
                "Is it silver?\u{1b}[2J",
                MatchRequirementTextError::ControlCharacter,
            ),
        ] {
            assert_eq!(Err(error), MatchRequirementText::try_from(value));
        }
        assert!(MatchRequirementText::try_from("x".repeat(600).as_str()).is_ok());
    }

    #[test]
    fn should_hold_at_most_five_requirements() {
        let five = vec![requirement(RequirementOrigin::BaseQueries); MatchRequirements::MAX];
        assert!(MatchRequirements::new(five.clone()).is_ok());

        let mut six = five;
        six.push(requirement(RequirementOrigin::BaseQueries));
        assert_eq!(Err(TooManyMatchRequirements), MatchRequirements::new(six));
    }

    #[test]
    fn should_apply_enhanced_description_requirements_only_where_permitted() {
        let base = requirement(RequirementOrigin::BaseQueries);
        let enhanced = requirement(RequirementOrigin::EnhancedDescription);
        for policy in [
            MatchingEvidencePolicy::TextOnly,
            MatchingEvidencePolicy::TextAndOneImage,
            MatchingEvidencePolicy::EnhancedTextAndFourImages,
        ] {
            assert!(base.applies_under(policy));
            assert_eq!(
                policy.permits_enhanced_intent(),
                enhanced.applies_under(policy)
            );
        }
    }

    #[test]
    fn should_not_fit_a_search_without_the_description_a_requirement_names() {
        let requirements = MatchRequirements::new(vec![
            requirement(RequirementOrigin::BaseQueries),
            requirement(RequirementOrigin::EnhancedDescription),
        ])
        .unwrap();

        assert!(requirements.fit(true));
        assert!(!requirements.fit(false));
        assert!(MatchRequirements::none().fit(false));
    }
}
