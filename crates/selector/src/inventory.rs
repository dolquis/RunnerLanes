//! What a runner listing proves about each bound candidate.

use crate::setup::Setup;
use runnerlanes_planner::Target;
use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

/// Runners to request per page, which is GitHub's maximum.
pub const PAGE_SIZE: usize = 100;
/// A longer listing is refused instead of being read in part.
pub const MAX_PAGES: usize = 3;
/// Oldest evidence that may support a local route.
pub const MAX_AGE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Label<'r> {
    pub name: &'r str,
    /// GitHub's `read-only` type. Other labels are the runner's own claim.
    pub read_only: bool,
}

/// One registration, as GitHub spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Runner<'r> {
    pub id: u64,
    pub os: &'r str,
    pub status: &'r str,
    pub busy: bool,
    pub labels: &'r [Label<'r>],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page<'r> {
    /// Age according to the response's own date. `None` means unknown.
    pub age: Option<Duration>,
    pub total_count: usize,
    pub runners: &'r [Runner<'r>],
}

/// The outcome of one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply<'r> {
    /// Status 200 with a body that was decoded in full.
    Page(Page<'r>),
    /// Any other status. `rate_limited` tells a limit from a missing permission.
    Status {
        code: u16,
        rate_limited: bool,
    },
    /// Status 200 with a body that could not be decoded.
    Malformed,
    Disconnected,
    TimedOut,
}

/// Why a listing cannot support a local route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    AccessDenied,
    RateLimited,
    TimedOut,
    Unavailable,
    /// Pages are missing, repeat a runner or disagree about the total.
    Incomplete,
    Malformed,
    /// The listing is too old or its age is unknown.
    Stale,
}

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AccessDenied => "access_denied",
            Self::RateLimited => "rate_limited",
            Self::TimedOut => "timed_out",
            Self::Unavailable => "unavailable",
            Self::Incomplete => "incomplete",
            Self::Malformed => "malformed",
            Self::Stale => "stale",
        })
    }
}

impl<'r> Reply<'r> {
    pub(crate) fn page(self) -> Result<Page<'r>, Unreadable> {
        Err(match self {
            Self::Page(page) => return Ok(page),
            Self::TimedOut => Unreadable::TimedOut,
            Self::Disconnected => Unreadable::Unavailable,
            Self::Malformed => Unreadable::Malformed,
            Self::Status { code, rate_limited } => match code {
                429 => Unreadable::RateLimited,
                403 if rate_limited => Unreadable::RateLimited,
                401 | 403 | 404 => Unreadable::AccessDenied,
                500..=599 => Unreadable::Unavailable,
                _ => Unreadable::Malformed,
            },
        })
    }
}

/// What the listing says about one binding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Sighting {
    /// Any registration that carries the purpose label, online or not.
    pub registered: bool,
    online: bool,
    /// Online with the expected target and the acceptance label.
    pub accepting: bool,
    pub busy: bool,
}

/// A listing under construction. It keeps no text from a reply.
#[derive(Debug)]
pub(crate) struct Listing {
    repository: u64,
    total: Option<usize>,
    seen: BTreeSet<u64>,
    pub sightings: Vec<Sighting>,
    /// Two online registrations claim one binding, or one claims two. Closed
    /// registrations count, because their listeners are still running.
    pub ambiguous: bool,
    oldest: Duration,
    updated: Duration,
}

impl Listing {
    pub fn new(setup: &Setup<'_>, repository: u64, now: Duration) -> Self {
        Self {
            repository,
            total: None,
            seen: BTreeSet::new(),
            sightings: vec![Sighting::default(); setup.bindings.len()],
            ambiguous: false,
            oldest: Duration::ZERO,
            updated: now,
        }
    }

    /// Add the next page and tell whether the listing is now complete.
    pub fn add(
        &mut self,
        setup: &Setup<'_>,
        page: &Page<'_>,
        now: Duration,
    ) -> Result<bool, Unreadable> {
        let age = page.age.ok_or(Unreadable::Stale)?;
        self.oldest = self.age(now).max(age);
        self.updated = now;
        if self.oldest > MAX_AGE {
            return Err(Unreadable::Stale);
        }
        if page.runners.len() > PAGE_SIZE {
            return Err(Unreadable::Malformed);
        }
        let total = *self.total.get_or_insert(page.total_count);
        if total != page.total_count || total > PAGE_SIZE * MAX_PAGES {
            return Err(Unreadable::Incomplete);
        }
        for runner in page.runners {
            if !self.seen.insert(runner.id) {
                return Err(Unreadable::Incomplete);
            }
            self.see(setup, runner)?;
        }
        if self.seen.len() == total {
            return Ok(true);
        }
        // Only the last page may be short.
        if self.seen.len() > total || page.runners.len() < PAGE_SIZE {
            return Err(Unreadable::Incomplete);
        }
        Ok(false)
    }

    pub fn is_fresh(&self, now: Duration) -> bool {
        self.age(now) <= MAX_AGE
    }

    fn age(&self, now: Duration) -> Duration {
        self.oldest + now.saturating_sub(self.updated)
    }

    fn see(&mut self, setup: &Setup<'_>, runner: &Runner<'_>) -> Result<(), Unreadable> {
        let online = match runner.status {
            "online" => true,
            "offline" => false,
            _ => return Err(Unreadable::Malformed),
        };
        let target = target(runner);
        let carries = |name: &str| {
            let mut labels = runner.labels.iter();
            labels.any(|label| label.name.eq_ignore_ascii_case(name))
        };
        let mut claimed = false;
        for (index, binding) in setup.bindings.iter().enumerate() {
            // A registration whose target is unknown still occupies or reserves
            // the machine, but it can never be chosen.
            let matches = target.is_none_or(|target| target == setup.targets[index]);
            if binding.repository != self.repository || !matches || !carries(binding.purpose) {
                continue;
            }
            let sighting = &mut self.sightings[index];
            sighting.registered = true;
            sighting.busy |= runner.busy;
            if online {
                self.ambiguous |= sighting.online;
                sighting.online = true;
            }
            if online && target.is_some() {
                self.ambiguous |= claimed;
                claimed = true;
                sighting.accepting |= carries(binding.acceptance);
            }
        }
        Ok(())
    }
}

// GitHub has no architecture field. It reports the architecture as a label that
// the runner cannot edit.
fn target(runner: &Runner<'_>) -> Option<Target> {
    let has = |name: &str| {
        let mut labels = runner.labels.iter();
        labels.any(|label| label.read_only && label.name.eq_ignore_ascii_case(name))
    };
    let os = runner.os.to_ascii_lowercase();
    match (os.as_str(), has("x64"), has("arm64")) {
        ("windows", true, false) => Some(Target::WindowsX64),
        ("macos", false, true) => Some(Target::MacArm64),
        ("linux", true, false) => Some(Target::LinuxX64),
        ("linux", false, true) => Some(Target::LinuxArm64),
        _ => None,
    }
}
