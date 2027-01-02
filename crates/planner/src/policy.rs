//! The trusted definition of checks and the environments they may use.
//!
//! A policy never describes live availability. Validate it before placement.
//! An invalid policy is an error for the caller, not a reason to use Hosted.

use crate::Target;
use std::collections::BTreeSet;

/// The only policy version this library understands.
pub const POLICY_VERSION: u32 = 1;

/// A local candidate or a hosted fallback, as defined by the policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Environment<'a> {
    pub id: &'a str,
    pub target: Target,
    pub capabilities: &'a [&'a str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Check<'a> {
    pub id: &'a str,
    pub target: Target,
    /// Every capability the check needs, on local and hosted environments alike.
    pub capabilities: &'a [&'a str],
    /// IDs from [`Policy::candidates`]. Empty means the check always stays hosted.
    pub candidates: &'a [&'a str],
    /// An ID from [`Policy::fallbacks`].
    pub fallback: &'a str,
    /// A larger value is more important. It decides which checks get a local
    /// slot when there are too few, never how many checks run locally.
    pub priority: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy<'a> {
    pub version: u32,
    pub candidates: &'a [Environment<'a>],
    pub fallbacks: &'a [Environment<'a>],
    pub checks: &'a [Check<'a>],
}

/// The first problem found. Numbers are positions in the policy's own lists,
/// so an error never repeats text from a policy that failed validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyError {
    UnknownVersion,
    BlankCandidateId { candidate: usize },
    DuplicateCandidateId { candidate: usize },
    BlankFallbackId { fallback: usize },
    DuplicateFallbackId { fallback: usize },
    BlankCheckId { check: usize },
    DuplicateCheckId { check: usize },
    UndefinedCandidate { check: usize },
    UndefinedFallback { check: usize },
    IncompatibleFallback { check: usize },
}

/// A policy that passed [`Policy::validate`]. It cannot be built another way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidPolicy<'a>(Policy<'a>);

impl<'a> Policy<'a> {
    /// IDs that differ only in surrounding space or ASCII case are duplicates.
    /// References must repeat the defined ID exactly.
    pub fn validate(self) -> Result<ValidPolicy<'a>, PolicyError> {
        use PolicyError::*;

        if self.version != POLICY_VERSION {
            return Err(UnknownVersion);
        }
        check_ids(
            self.candidates.iter().map(|environment| environment.id),
            |candidate| BlankCandidateId { candidate },
            |candidate| DuplicateCandidateId { candidate },
        )?;
        check_ids(
            self.fallbacks.iter().map(|environment| environment.id),
            |fallback| BlankFallbackId { fallback },
            |fallback| DuplicateFallbackId { fallback },
        )?;
        check_ids(
            self.checks.iter().map(|check| check.id),
            |check| BlankCheckId { check },
            |check| DuplicateCheckId { check },
        )?;

        for (index, check) in self.checks.iter().enumerate() {
            let defined = |id: &&str| self.candidates.iter().any(|c| c.id == *id);
            if !check.candidates.iter().all(defined) {
                return Err(UndefinedCandidate { check: index });
            }
            let Some(fallback) = self.fallbacks.iter().find(|f| f.id == check.fallback) else {
                return Err(UndefinedFallback { check: index });
            };
            if !check.runs_on(fallback) {
                return Err(IncompatibleFallback { check: index });
            }
        }
        Ok(ValidPolicy(self))
    }
}

impl<'a> ValidPolicy<'a> {
    pub(crate) fn definition(&self) -> &Policy<'a> {
        &self.0
    }
}

impl Check<'_> {
    pub(crate) fn runs_on(&self, environment: &Environment<'_>) -> bool {
        self.target == environment.target
            && self
                .capabilities
                .iter()
                .all(|needed| environment.capabilities.contains(needed))
    }
}

fn check_ids<'a>(
    ids: impl Iterator<Item = &'a str>,
    blank: impl Fn(usize) -> PolicyError,
    duplicate: impl Fn(usize) -> PolicyError,
) -> Result<(), PolicyError> {
    let mut seen = BTreeSet::new();
    for (index, id) in ids.enumerate() {
        let id = id.trim();
        if id.is_empty() {
            return Err(blank(index));
        }
        if !seen.insert(id.to_ascii_lowercase()) {
            return Err(duplicate(index));
        }
    }
    Ok(())
}
