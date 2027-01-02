//! Offline decisions for a hosted selector.
//!
//! The selector lists runners once for a whole batch and turns the listing into
//! one route per check. This library holds the rules and the time limits. It has
//! no clock, network access or credential. [`start`] and the steps it returns
//! tell the caller what to do next, and the caller reports what happened.
//!
//! Output carries IDs from the trusted policy and fixed reason codes only. Text
//! from a listing cannot leave, because no output type borrows from a reply.

mod inventory;
mod local;
mod session;
mod setup;

pub use inventory::{Label, Page, Reply, Runner, Unreadable, MAX_AGE, MAX_PAGES, PAGE_SIZE};
pub use local::MAX_COMBINATIONS;
pub use session::{
    start, Access, Fetch, Progress, Wait, AUTO_BUDGET, LOCAL_INTERVAL, MAX_RELISTS,
    RELIST_INTERVAL, REQUEST_TIMEOUT,
};
pub use setup::{Binding, Setup, SetupError, DEFAULT_LOCAL_WAIT, MAX_LOCAL_WAIT};

use runnerlanes_planner::CheckRoute;
use std::fmt;

/// What the workflow asked for. It never overrides the trust decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Auto,
    HostedOnly,
    LocalOnly,
}

impl Mode {
    /// An unknown name is an error for every request, never a hosted route.
    pub fn parse(name: &str) -> Result<Self, Failure> {
        match name {
            "auto" => Ok(Self::Auto),
            "hosted_only" => Ok(Self::HostedOnly),
            "local_only" => Ok(Self::LocalOnly),
            _ => Err(Failure::UnknownMode),
        }
    }
}

/// Why a check got its route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The planner's own reason. The evidence was complete or not needed.
    Placement(runnerlanes_planner::Reason),
    /// Local-only mode placed the check behind other work on its machine.
    Queued,
    /// The trust decision refused local machines.
    Refused(&'static str),
    /// The runner listing could not be used.
    Unreadable(Unreadable),
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use runnerlanes_planner::Reason as Planner;
        f.write_str(match self {
            Self::Placement(Planner::HostedOnly) => "hosted_only",
            Self::Placement(Planner::AmbiguousInventory) => "ambiguous_inventory",
            Self::Placement(Planner::Assigned) => "assigned",
            Self::Placement(Planner::NoCandidate) => "no_candidate",
            Self::Placement(Planner::NotAccepting) => "not_accepting",
            Self::Placement(Planner::SlotTaken) => "slot_taken",
            Self::Queued => "queued",
            Self::Refused(code) => code,
            Self::Unreadable(cause) => return cause.fmt(f),
        })
    }
}

/// The route for one check. Both IDs come from the policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice<'p> {
    pub check: &'p str,
    pub route: CheckRoute<'p>,
    pub reason: Reason,
}

/// Why there is no selection. The caller must fail visibly and must not
/// replace a failure with hosted routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    UnknownMode,
    /// Local-only mode cannot override the trust decision.
    Refused(&'static str),
    /// Local-only mode has no usable listing.
    Unreadable(Unreadable),
    /// Local-only mode cannot tell machines or registrations apart.
    AmbiguousInventory,
    /// Waiting cannot help. Even with every machine idle, the checks need more
    /// environments than the machines can run one at a time.
    Unplaceable,
    /// At the end of the wait, a needed runner was still missing, offline or
    /// closed, or its machine was busy in another environment.
    LocalUnavailable,
    /// The policy offers more combinations than local-only mode examines.
    TooManyCombinations,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownMode => "unknown_mode",
            Self::Refused(code) => code,
            Self::Unreadable(cause) => return cause.fmt(f),
            Self::AmbiguousInventory => "ambiguous_inventory",
            Self::Unplaceable => "unplaceable",
            Self::LocalUnavailable => "local_unavailable",
            Self::TooManyCombinations => "too_many_combinations",
        })
    }
}

impl std::error::Error for Failure {}
