//! One batch from the trust decision to its routes, under one deadline.
//!
//! Times are measured from the moment the selector job began its work, so the
//! lookup behind the trust decision counts as well.

use crate::inventory::{Listing, Reply, Unreadable};
use crate::setup::Setup;
use crate::{local, Choice, Failure, Reason};
use runnerlanes_guard::trust::{self, Admitted, Refusal, Request};
use runnerlanes_planner::{CheckRoute, Decision, Reason as Planner};
use std::time::Duration;

/// Limit for automatic mode, shared by every request and wait of the batch.
pub const AUTO_BUDGET: Duration = Duration::from_secs(4);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
/// Pause before automatic mode lists again for a runner that is registering.
pub const RELIST_INTERVAL: Duration = Duration::from_secs(1);
pub const MAX_RELISTS: usize = 2;
/// Pause between listings in local-only mode.
pub const LOCAL_INTERVAL: Duration = Duration::from_secs(5);

/// What the caller must do next.
#[derive(Debug)]
pub enum Progress<'s, 'p> {
    Fetch(Fetch<'s, 'p>),
    Wait(Wait<'s, 'p>),
    Done(Result<Vec<Choice<'p>>, Failure>),
}

/// Request one page. This is the only step that needs the management credential,
/// so a refused request never leads to it.
#[derive(Debug)]
pub struct Fetch<'s, 'p> {
    run: Run<'s, 'p>,
    listing: Listing,
    page: usize,
    started: Duration,
    timeout: Duration,
}

/// Do nothing for a while, then call [`Wait::resume`].
#[derive(Debug)]
pub struct Wait<'s, 'p> {
    run: Run<'s, 'p>,
    duration: Duration,
}

#[derive(Debug)]
struct Run<'s, 'p> {
    setup: &'s Setup<'p>,
    admitted: Admitted<'s>,
    local_only: bool,
    deadline: Duration,
    relists: usize,
    /// The last complete listing in automatic mode.
    complete: Option<Listing>,
}

/// Begin a batch `now` after the selector job started its work.
///
/// The trust decision comes first. A mode can narrow it but never widen it.
pub fn start<'s, 'p>(
    setup: &'s Setup<'p>,
    policy: &'s trust::Policy,
    request: &Request<'_>,
    now: Duration,
) -> Progress<'s, 'p> {
    let local_only = request.mode == "local_only";
    let admitted = match trust::evaluate(policy, request) {
        Ok(admitted) => admitted,
        Err(Refusal::UnknownMode) => return Progress::Done(Err(Failure::UnknownMode)),
        Err(Refusal::HostedOnly) => return Progress::Done(Ok(explain(setup.hosted_only()))),
        Err(refusal) if local_only => return Progress::Done(Err(Failure::Refused(refusal))),
        Err(refusal) => return Progress::Done(Ok(all_hosted(setup, Reason::Refused(refusal)))),
    };
    let repository = admitted.repository();

    // Skip the listing if it could not change any route.
    if local_only {
        if !local::needed(setup) {
            return Progress::Done(Ok(explain(setup.plan(|_| false))));
        }
        if let Err(failure) = local::feasible(setup, repository) {
            return Progress::Done(Err(failure));
        }
    } else if locals(&setup.plan(|b| setup.bindings[b].repository == repository)) == 0 {
        return Progress::Done(Ok(explain(setup.plan(|_| false))));
    }

    Run {
        setup,
        admitted,
        local_only,
        deadline: if local_only {
            setup.local_wait
        } else {
            AUTO_BUDGET
        },
        relists: 0,
        complete: None,
    }
    .list(now)
}

impl<'s, 'p> Fetch<'s, 'p> {
    /// Proof for reading the credential, and the API origin to contact.
    pub fn admitted(&self) -> &Admitted<'s> {
        &self.run.admitted
    }

    /// Page number, starting at 1. Ask for [`PAGE_SIZE`](crate::PAGE_SIZE) runners.
    pub fn page(&self) -> usize {
        self.page
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Report the outcome at `now`. A reply after the timeout is not used.
    pub fn reply(mut self, now: Duration, reply: Reply<'_>) -> Progress<'s, 'p> {
        let late = now.saturating_sub(self.started) > self.timeout;
        let page = if late {
            Err(Unreadable::TimedOut)
        } else {
            reply.page()
        };
        match page.and_then(|page| self.listing.add(self.run.setup, &page, now)) {
            Ok(true) => self.run.decide(self.listing, now),
            Ok(false) => {
                let page = self.page + 1;
                self.run.fetch(self.listing, page, now)
            }
            Err(cause) => self.run.unreadable(cause, now),
        }
    }
}

impl<'s, 'p> Wait<'s, 'p> {
    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn resume(self, now: Duration) -> Progress<'s, 'p> {
        self.run.list(now)
    }
}

impl<'s, 'p> Run<'s, 'p> {
    fn list(self, now: Duration) -> Progress<'s, 'p> {
        let listing = Listing::new(self.setup, self.admitted.repository(), now);
        self.fetch(listing, 1, now)
    }

    fn fetch(self, listing: Listing, page: usize, now: Duration) -> Progress<'s, 'p> {
        let timeout = REQUEST_TIMEOUT.min(self.deadline.saturating_sub(now));
        if timeout.is_zero() {
            return self.unreadable(Unreadable::TimedOut, now);
        }
        Progress::Fetch(Fetch {
            run: self,
            listing,
            page,
            started: now,
            timeout,
        })
    }

    fn wait(self, duration: Duration) -> Progress<'s, 'p> {
        Progress::Wait(Wait {
            run: self,
            duration,
        })
    }

    fn decide(mut self, listing: Listing, now: Duration) -> Progress<'s, 'p> {
        if self.local_only {
            return self.decide_local(&listing, now);
        }
        let in_time = now + RELIST_INTERVAL < self.deadline;
        if in_time && self.relists < MAX_RELISTS && self.registering(&listing) {
            self.relists += 1;
            self.complete = Some(listing);
            return self.wait(RELIST_INTERVAL);
        }
        Progress::Done(Ok(self.automatic(&listing)))
    }

    fn decide_local(self, listing: &Listing, now: Duration) -> Progress<'s, 'p> {
        if listing.ambiguous {
            return Progress::Done(Err(Failure::AmbiguousInventory));
        }
        if let Some(choices) = local::place(self.setup, &listing.sightings) {
            return Progress::Done(Ok(choices));
        }
        if now + LOCAL_INTERVAL < self.deadline {
            return self.wait(LOCAL_INTERVAL);
        }
        Progress::Done(Err(Failure::LocalUnavailable))
    }

    /// Whether a runner that is between registrations would add a local check.
    fn registering(&self, listing: &Listing) -> bool {
        let repository = self.admitted.repository();
        let missing = |b: usize| {
            !listing.sightings[b].registered && self.setup.bindings[b].repository == repository
        };
        let free = |b| self.is_free(listing, b);
        let current = locals(&self.setup.plan(free));
        let hoped = self
            .setup
            .plan(|b| free(b) || (missing(b) && !self.is_taken(listing, b)));
        !listing.ambiguous && locals(&hoped) > current
    }

    fn automatic(&self, listing: &Listing) -> Vec<Choice<'p>> {
        if listing.ambiguous {
            return all_hosted(self.setup, Reason::Placement(Planner::AmbiguousInventory));
        }
        explain(self.setup.plan(|binding| self.is_free(listing, binding)))
    }

    fn is_free(&self, listing: &Listing, binding: usize) -> bool {
        listing.sightings[binding].accepting && !self.is_taken(listing, binding)
    }

    // One busy registration uses the machine's only slot.
    fn is_taken(&self, listing: &Listing, binding: usize) -> bool {
        let machine = self.setup.bindings[binding].machine;
        let all = self.setup.bindings.iter().zip(&listing.sightings);
        all.into_iter()
            .any(|(other, sighting)| sighting.busy && other.machine == machine)
    }

    /// A failed repeat does not spoil the complete listing before it. Pages of
    /// two listings are never combined.
    fn unreadable(self, cause: Unreadable, now: Duration) -> Progress<'s, 'p> {
        if self.local_only {
            return Progress::Done(Err(Failure::Unreadable(cause)));
        }
        Progress::Done(Ok(match &self.complete {
            Some(listing) if listing.is_fresh(now) => self.automatic(listing),
            _ => all_hosted(self.setup, Reason::Unreadable(cause)),
        }))
    }
}

fn locals(plan: &[Decision<'_>]) -> usize {
    let is_local = |d: &&Decision<'_>| matches!(d.route, CheckRoute::Local(_));
    plan.iter().filter(is_local).count()
}

fn explain<'p>(plan: Vec<Decision<'p>>) -> Vec<Choice<'p>> {
    plan.into_iter()
        .map(|decision| Choice {
            check: decision.check,
            route: decision.route,
            reason: Reason::Placement(decision.reason),
        })
        .collect()
}

fn all_hosted<'p>(setup: &Setup<'p>, reason: Reason) -> Vec<Choice<'p>> {
    let mut choices = explain(setup.hosted_only());
    for choice in &mut choices {
        choice.reason = reason;
    }
    choices
}
