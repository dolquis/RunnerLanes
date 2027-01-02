//! The slot's state machine, without any input or output.
//!
//! [`Machine::next`] names one action, or the time to wait. The caller saves
//! [`Machine::record`], performs the action and reports the result to
//! [`Machine::apply`]. Each action follows from a saved record. After a crash,
//! [`Machine::restore`] continues from that record, and every unfinished step
//! leads to a check before anything is repeated.
//!
//! The slot is free only in [`Phase::Idle`]. It stays occupied until the worker
//! is gone, its registration is confirmed absent and its work area is clean.

use crate::ports::Unavailable;
use crate::ports::{CleanFailed, Liveness, RegisterError, Removal, Runner, StartError};
use runnerlanes_guard::Destination;
use std::fmt;
use std::time::Duration;

/// Time limits and budgets.
pub mod limits {
    use std::time::Duration;

    /// Interval between checks of a worker or its registration.
    pub const POLL: Duration = Duration::from_secs(5);
    /// First wait after a failure. It doubles with every further failure.
    pub const FIRST_RETRY: Duration = Duration::from_secs(5);
    pub const LONGEST_RETRY: Duration = Duration::from_secs(300);
    /// Consecutive registrations without a job before the slot blocks.
    pub const MAX_FAILURES: u32 = 5;
    /// Time for a started runner to appear online.
    pub const ONLINE: Duration = Duration::from_secs(120);
    /// Time for GitHub to remove the registration of a finished runner.
    pub const REMOVAL: Duration = Duration::from_secs(30);
    /// Time for a worker to exit after its registration is gone.
    pub const EXIT: Duration = Duration::from_secs(300);
}

const MAX_SLOT: usize = 40;
const MAX_NAME: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invalid {
    /// Not 1 to 40 lowercase letters, digits, `.`, `_` or `-`.
    Slot,
    Repository,
    /// Not 1 to 64 ASCII letters, digits, `.`, `_` or `-`.
    ProfileName,
    Label,
    /// The purpose and acceptance labels are equal, ignoring case.
    EqualLabels,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Slot => "invalid_slot",
            Self::Repository => "invalid_repository",
            Self::ProfileName => "invalid_profile_name",
            Self::Label => "invalid_label",
            Self::EqualLabels => "equal_labels",
        })
    }
}

impl std::error::Error for Invalid {}

/// One repository and environment that may use the slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    name: String,
    repository: u64,
    destination: Destination,
    purpose: String,
    acceptance: String,
}

impl Profile {
    pub fn new(
        name: &str,
        repository: u64,
        destination: Destination,
        purpose: &str,
        acceptance: &str,
    ) -> Result<Self, Invalid> {
        if !is_name(name) {
            return Err(Invalid::ProfileName);
        }
        if repository == 0 {
            return Err(Invalid::Repository);
        }
        if !is_name(purpose) || !is_name(acceptance) {
            return Err(Invalid::Label);
        }
        if purpose.eq_ignore_ascii_case(acceptance) {
            return Err(Invalid::EqualLabels);
        }
        Ok(Self {
            name: name.to_owned(),
            repository,
            destination,
            purpose: purpose.to_owned(),
            acceptance: acceptance.to_owned(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// GitHub's numeric ID.
    pub fn repository(&self) -> u64 {
        self.repository
    }

    pub fn destination(&self) -> Destination {
        self.destination
    }

    /// Label that names this environment for as long as a runner is registered.
    pub fn purpose(&self) -> &str {
        &self.purpose
    }

    /// Label that is present only while the runner accepts a job.
    pub fn acceptance(&self) -> &str {
        &self.acceptance
    }
}

pub(crate) fn is_slot(text: &str) -> bool {
    let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b);
    (1..=MAX_SLOT).contains(&text.len()) && text.bytes().all(allowed)
}

fn is_name(text: &str) -> bool {
    (1..=MAX_NAME).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Process identity from the platform adapter. It must stay unique when the
/// system reuses a process ID or restarts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerId(String);

impl WorkerId {
    /// Accept 1 to 200 visible ASCII characters without spaces, except a single
    /// hyphen, which stands for a missing ID in the record.
    pub fn new(text: &str) -> Option<Self> {
        let valid = (1..=200).contains(&text.len())
            && text.bytes().all(|b| b.is_ascii_graphic())
            && text != "-";
        valid.then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What is known about the registration of a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// None exists.
    None,
    /// It was requested, and no answer was saved.
    Unconfirmed,
    /// GitHub's runner ID.
    Runner(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The number is reserved. The launcher starts next.
    Preparing,
    /// The launcher waits for a configuration. GitHub is asked for one next.
    Registering,
    /// The configuration was or will be sent. The runner has to appear online.
    HandedOver,
    /// The acceptance label is added next.
    Opening,
    Accepting,
    /// The label is removed, then the worker finishes or its idle registration
    /// is removed.
    Closing,
    /// The worker has ended or must end. Confirm that, remove the rest and
    /// return the slot.
    Retiring,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// No job is known. Counts against the budget.
    NoJob,
    /// It ran a job.
    Served,
    /// Ended by a pause or a profile change.
    Withdrawn,
}

/// One worker, from the reservation of its number to the return of the slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    /// Never used again on this machine.
    pub number: u64,
    pub runner_name: String,
    pub profile: Profile,
    pub worker: Option<WorkerId>,
    pub claim: Claim,
    pub stage: Stage,
    pub outcome: Outcome,
    /// The acceptance label may have been present.
    pub opened: bool,
    /// The supervisor decided to remove the registration itself.
    pub removing: bool,
}

/// Why the slot is closed or needs attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// A registration uses this slot's naming scheme, but not its record.
    UnknownRegistration,
    /// GitHub's runner ID and name do not match the record.
    RegistrationMismatch,
    /// The recorded worker can be neither found nor ruled out.
    UnknownWorker,
    /// A new number already has a work area, so the record may be outdated.
    WorkAreaExists,
    RepositoryRefused,
    TooManyFailures,
    /// The registration is gone, but the worker still runs.
    WorkerLingers,
    /// The worker is gone, but GitHub still reports its job.
    RegistrationBusy,
    /// A registration whose answer was lost still exists.
    UnconfirmedRegistration,
    CleanupFailed,
    GitHubUnavailable,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownRegistration => "unknown_registration",
            Self::RegistrationMismatch => "registration_mismatch",
            Self::UnknownWorker => "unknown_worker",
            Self::WorkAreaExists => "work_area_exists",
            Self::RepositoryRefused => "repository_refused",
            Self::TooManyFailures => "too_many_failures",
            Self::WorkerLingers => "worker_lingers",
            Self::RegistrationBusy => "registration_busy",
            Self::UnconfirmedRegistration => "unconfirmed_registration",
            Self::CleanupFailed => "cleanup_failed",
            Self::GitHubUnavailable => "github_unavailable",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// The slot is free.
    Idle,
    Occupied(Work),
    /// Only an operator can continue. Any worker keeps the slot.
    Blocked {
        reason: Reason,
        work: Option<Work>,
    },
}

/// Everything that must survive a restart. It holds no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub slot: String,
    pub next_number: u64,
    pub paused: bool,
    pub profile: Profile,
    pub next_profile: Option<Profile>,
    pub failures: u32,
    pub phase: Phase,
}

impl Record {
    /// The first record of a machine. It starts paused. Never use it to replace
    /// a missing or damaged record, because numbers would repeat.
    pub fn first(slot: &str, profile: Profile) -> Result<Self, Invalid> {
        if !is_slot(slot) {
            return Err(Invalid::Slot);
        }
        Ok(Self {
            slot: slot.to_owned(),
            next_number: 1,
            paused: true,
            profile,
            next_profile: None,
            failures: 0,
            phase: Phase::Idle,
        })
    }

    pub fn work(&self) -> Option<&Work> {
        match &self.phase {
            Phase::Idle => None,
            Phase::Occupied(work) => Some(work),
            Phase::Blocked { work, .. } => work.as_ref(),
        }
    }

    pub(crate) fn runner_name(&self, number: u64) -> String {
        format!("rl-{}-{number}", self.slot)
    }

    /// Whether a runner name follows this slot's scheme.
    fn names(&self, runner: &str) -> bool {
        runner
            .strip_prefix("rl-")
            .and_then(|rest| rest.strip_prefix(self.slot.as_str()))
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    }
}

/// One step for the caller. Its details are in the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// List the registrations of the worker's repository, or of the profile's
    /// if the slot is free.
    List,
    /// Read the profile's repository and decide whether it may register now.
    Check,
    Start,
    Register,
    HandOver,
    Probe,
    Inspect,
    Open,
    Close,
    Remove,
    Clean,
    /// Return the slot without a cleanup, because the start was not confirmed.
    /// The work area may belong to an earlier worker. No adapter is called.
    Release,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Act(Action),
    /// Nothing to do before this time.
    Until(Duration),
    /// Nothing to do before a command.
    Rest,
}

/// The result of an action.
#[derive(Debug)]
pub enum Event {
    Listed(Result<Vec<Runner>, Unavailable>),
    /// Whether the repository may use this machine.
    Checked(Result<bool, Unavailable>),
    Started(Result<WorkerId, StartError>),
    Registered(Result<u64, RegisterError>),
    /// Whether the whole configuration was written.
    HandedOver(bool),
    Probed(Liveness),
    Inspected(Result<Option<Runner>, Unavailable>),
    Opened(Result<(), Unavailable>),
    Closed(Result<(), Unavailable>),
    Removed(Result<Removal, Unavailable>),
    Cleaned(Result<(), CleanFailed>),
    Released,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Paused,
    /// Free and about to register.
    Ready,
    /// Waiting after a failure.
    Waiting,
    Preparing,
    Accepting,
    Busy,
    Draining,
    Retiring,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Open,
    Closed,
    /// The label may be present, and GitHub did not confirm either case.
    Unknown,
}

/// What a local observer may see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub admission: Admission,
    pub occupied: bool,
    pub reason: Option<Reason>,
    pub work_number: Option<u64>,
}

/// Knowledge that is checked again after a restart.
#[derive(Debug, Clone, Default)]
struct Live {
    /// Start of the current stage.
    since: Duration,
    /// Next time to look at the worker, to call GitHub and to register.
    probe_at: Duration,
    call_at: Duration,
    ready_at: Duration,
    /// Consecutive calls without an answer.
    missed: u32,
    /// The call that was not answered last.
    missing: Option<Action>,
    /// GitHub answered since the start of this process.
    confirmed: bool,
    surveyed: bool,
    undelivered: bool,
    busy: bool,
    closed: bool,
    gone: bool,
    /// The registration is idle, so a removal may be sent.
    removable: bool,
    /// GitHub did not find the registration at this time.
    absent_since: Option<Duration>,
    notice: Option<Reason>,
}

pub struct Machine {
    record: Record,
    live: Live,
}

impl Machine {
    /// Continue from a saved record. The caller must hold the supervisor lock.
    pub fn restore(record: Record, now: Duration) -> Self {
        let mut machine = Self {
            live: Live {
                since: now,
                ready_at: now + retry_delay(record.failures),
                ..Live::default()
            },
            record,
        };
        // The launcher's input closed with the previous process. Without a
        // configuration it exits, so only the cleanup is left.
        if let Phase::Occupied(work) = &mut machine.record.phase {
            if matches!(work.stage, Stage::Preparing | Stage::Registering) {
                work.stage = Stage::Retiring;
            }
        }
        machine
    }

    pub fn record(&self) -> &Record {
        &self.record
    }

    /// Whether the launcher still waits for its configuration. The caller must
    /// drop the launcher's input and the configuration as soon as this is false.
    pub fn needs_input(&self) -> bool {
        matches!(&self.record.phase, Phase::Occupied(work)
            if work.stage == Stage::Registering || self.live.undelivered)
    }

    /// Accept work. This also retries a blocked slot, with every check repeated.
    pub fn resume(&mut self, now: Duration) {
        self.record.paused = false;
        self.live.surveyed = false;
        let Phase::Blocked { reason, work } = &mut self.record.phase else {
            return;
        };
        // Look at a contradictory registration again before changing it.
        let closed = *reason == Reason::RegistrationMismatch;
        self.record.failures = 0;
        self.record.phase = match work.take() {
            None => Phase::Idle,
            Some(mut work) => {
                if work.outcome == Outcome::NoJob {
                    work.outcome = Outcome::Withdrawn;
                }
                if work.stage != Stage::Retiring {
                    work.stage = Stage::Closing;
                }
                Phase::Occupied(work)
            }
        };
        self.live = Live {
            since: now,
            closed,
            ..Live::default()
        };
        self.promote();
    }

    /// Accept no more work. A running job finishes.
    pub fn pause(&mut self, now: Duration) {
        self.record.paused = true;
        self.withdraw(now);
    }

    /// Use another profile after the current worker and its registration are
    /// gone.
    pub fn switch(&mut self, profile: Profile, now: Duration) {
        if profile == self.record.profile {
            self.record.next_profile = None;
            return;
        }
        self.record.next_profile = Some(profile);
        self.promote();
        self.withdraw(now);
    }

    fn promote(&mut self) {
        if self.record.phase == Phase::Idle {
            if let Some(profile) = self.record.next_profile.take() {
                self.record.profile = profile;
                // The failures belong to the previous profile.
                self.record.failures = 0;
                self.live.surveyed = false;
            }
        }
    }

    fn withdraw(&mut self, now: Duration) {
        let Phase::Occupied(work) = &mut self.record.phase else {
            return;
        };
        let stage = match work.stage {
            Stage::Preparing | Stage::Registering => Stage::Retiring,
            Stage::HandedOver if self.live.undelivered => Stage::Retiring,
            Stage::HandedOver | Stage::Opening | Stage::Accepting => Stage::Closing,
            Stage::Closing | Stage::Retiring => return,
        };
        if work.outcome == Outcome::NoJob {
            work.outcome = Outcome::Withdrawn;
        }
        self.enter(stage, now);
    }

    pub fn next(&self, now: Duration) -> Step {
        let live = &self.live;
        let work = match &self.record.phase {
            Phase::Idle if self.record.paused => return Step::Rest,
            Phase::Idle => {
                let action = if live.surveyed {
                    Action::Check
                } else {
                    Action::List
                };
                return at(live.ready_at.max(live.call_at), now, action);
            }
            // Close admission, but touch no registration of another owner.
            Phase::Blocked {
                reason,
                work: Some(work),
            } if work.opened
                && !live.closed
                && *reason != Reason::RegistrationMismatch
                && work.claim != Claim::None =>
            {
                return at(live.call_at, now, Action::Close);
            }
            Phase::Blocked { .. } => return Step::Rest,
            Phase::Occupied(work) => work,
        };
        let call = match work.stage {
            Stage::Preparing => return Step::Act(Action::Start),
            Stage::Registering => return Step::Act(Action::Register),
            Stage::HandedOver if live.undelivered => return Step::Act(Action::HandOver),
            Stage::Retiring if !live.gone => return at(live.probe_at, now, Action::Probe),
            Stage::Retiring => match work.claim {
                Claim::None if work.worker.is_none() => Action::Release,
                Claim::None => Action::Clean,
                Claim::Unconfirmed => Action::List,
                Claim::Runner(_) if live.absent_since.is_some() => Action::List,
                Claim::Runner(_) if live.removable => Action::Remove,
                Claim::Runner(_) => Action::Inspect,
            },
            Stage::Opening => Action::Open,
            Stage::Closing if !live.closed => Action::Close,
            Stage::Closing if live.removable => Action::Remove,
            Stage::HandedOver | Stage::Accepting | Stage::Closing => Action::Inspect,
        };
        if work.stage != Stage::Retiring && live.probe_at <= live.call_at {
            return at(live.probe_at, now, Action::Probe);
        }
        at(live.call_at, now, call)
    }

    /// Record the result of the action that [`Machine::next`] named.
    pub fn apply(&mut self, event: Event, now: Duration) {
        match event {
            Event::Listed(Err(error)) => self.miss(Action::List, error, now),
            Event::Inspected(Err(error)) => self.miss(Action::Inspect, error, now),
            Event::Opened(Err(error)) => self.miss(Action::Open, error, now),
            Event::Closed(Err(error)) => self.miss(Action::Close, error, now),
            Event::Removed(Err(error)) => {
                self.live.removable = false;
                self.miss(Action::Remove, error, now);
            }
            Event::Listed(Ok(runners)) => {
                self.answered(Action::List, now);
                self.listed(&runners, now);
            }
            Event::Checked(result) => self.checked(result, now),
            Event::Started(result) => self.started(result, now),
            Event::Registered(result) => self.registered(result, now),
            Event::HandedOver(complete) => {
                self.live.undelivered = false;
                self.live.since = now;
                if !complete {
                    self.enter(Stage::Closing, now);
                }
            }
            Event::Probed(liveness) => self.probed(liveness, now),
            Event::Inspected(Ok(runner)) => {
                self.answered(Action::Inspect, now);
                self.inspected(runner, now);
            }
            Event::Opened(Ok(())) => {
                self.answered(Action::Open, now);
                self.enter(Stage::Accepting, now);
            }
            Event::Closed(Ok(())) => {
                self.answered(Action::Close, now);
                self.live.closed = true;
                self.live.call_at = now;
            }
            Event::Removed(Ok(removal)) => {
                self.answered(Action::Remove, now);
                self.live.removable = false;
                // An accepted removal is not a proof. Look again either way.
                if removal == Removal::Refused {
                    if let Some(work) = self.work_mut() {
                        work.removing = false;
                    }
                }
            }
            Event::Cleaned(Ok(())) | Event::Released => self.release(now),
            Event::Cleaned(Err(CleanFailed)) => {
                self.live.notice = Some(Reason::CleanupFailed);
                self.live.call_at = now + limits::LONGEST_RETRY;
            }
        }
    }

    fn listed(&mut self, runners: &[Runner], now: Duration) {
        let Phase::Occupied(work) = &mut self.record.phase else {
            if runners.iter().any(|r| self.record.names(&r.name)) {
                self.block(Reason::UnknownRegistration, now);
            } else {
                self.live.surveyed = true;
                self.live.call_at = now;
            }
            return;
        };
        let named = runners.iter().find(|r| r.name == work.runner_name);
        match work.claim {
            Claim::Unconfirmed if named.is_some() => {
                self.live.notice = Some(Reason::UnconfirmedRegistration);
                self.live.call_at = now + limits::LONGEST_RETRY;
                return;
            }
            Claim::Runner(id) => {
                if runners.iter().any(|r| r.id == id) {
                    self.live.absent_since = None;
                    return;
                }
                if named.is_some() {
                    self.block(Reason::RegistrationMismatch, now);
                    return;
                }
                // GitHub removes the registration only after a job.
                if work.opened && !work.removing {
                    work.outcome = Outcome::Served;
                }
            }
            Claim::Unconfirmed | Claim::None => {}
        }
        work.claim = Claim::None;
        self.live.notice = None;
        self.live.call_at = now;
    }

    fn checked(&mut self, result: Result<bool, Unavailable>, now: Duration) {
        // List again before the next attempt, whatever the answer is.
        self.live.surveyed = false;
        match result {
            Err(error) => self.miss(Action::Check, error, now),
            Ok(false) => self.block(Reason::RepositoryRefused, now),
            Ok(true) => {
                let number = self.record.next_number;
                self.record.next_number += 1;
                self.record.phase = Phase::Occupied(Work {
                    number,
                    runner_name: self.record.runner_name(number),
                    profile: self.record.profile.clone(),
                    worker: None,
                    claim: Claim::None,
                    stage: Stage::Preparing,
                    outcome: Outcome::NoJob,
                    opened: false,
                    removing: false,
                });
                self.live = Live {
                    since: now,
                    ..Live::default()
                };
            }
        }
    }

    fn started(&mut self, result: Result<WorkerId, StartError>, now: Duration) {
        match result {
            Ok(worker) => {
                if let Some(work) = self.work_mut() {
                    work.worker = Some(worker);
                    work.claim = Claim::Unconfirmed;
                }
                self.enter(Stage::Registering, now);
            }
            Err(StartError::Failed) => self.enter(Stage::Retiring, now),
            Err(StartError::AreaExists) => {
                // The area belongs to an earlier worker. Forget this one, so
                // that no cleanup touches it.
                self.record.phase = Phase::Idle;
                self.block(Reason::WorkAreaExists, now);
            }
        }
    }

    fn registered(&mut self, result: Result<u64, RegisterError>, now: Duration) {
        let Some(work) = self.work_mut() else {
            return;
        };
        match result {
            // GitHub never assigns zero. Treat it as an unusable answer.
            Ok(id) if id > 0 => {
                work.claim = Claim::Runner(id);
                self.enter(Stage::HandedOver, now);
                self.live.undelivered = true;
                return;
            }
            Ok(_) | Err(RegisterError::Uncertain) => {}
            Err(RegisterError::NameTaken) => work.claim = Claim::None,
            Err(RegisterError::NotCreated { retry_after }) => {
                work.claim = Claim::None;
                self.live.ready_at = now + retry_after.unwrap_or_default();
            }
        }
        self.enter(Stage::Retiring, now);
    }

    fn probed(&mut self, liveness: Liveness, now: Duration) {
        self.live.probe_at = now + limits::POLL;
        let Phase::Occupied(work) = &self.record.phase else {
            return;
        };
        let retiring = work.stage == Stage::Retiring;
        match liveness {
            Liveness::Unknown => self.block(Reason::UnknownWorker, now),
            Liveness::Gone => {
                if !retiring {
                    self.enter(Stage::Retiring, now);
                }
                self.live.gone = true;
                self.live.notice = None;
                self.live.since = now;
            }
            Liveness::Alive => {
                let expected = if retiring {
                    Some(self.live.since)
                } else {
                    self.live.absent_since
                };
                if expected.is_some_and(|since| now >= since + limits::EXIT) {
                    self.live.notice = Some(Reason::WorkerLingers);
                } else if self.live.notice == Some(Reason::WorkerLingers) {
                    self.live.notice = None;
                }
            }
        }
    }

    fn inspected(&mut self, runner: Option<Runner>, now: Duration) {
        let late = now >= self.live.since + limits::ONLINE;
        let settled = now >= self.live.since + limits::REMOVAL;
        let Phase::Occupied(work) = &mut self.record.phase else {
            return;
        };
        let Some(runner) = runner else {
            self.live.busy = false;
            self.live.missed = 0;
            self.live.absent_since.get_or_insert(now);
            if work.stage == Stage::Retiring {
                self.live.call_at = now;
            } else if work.stage == Stage::HandedOver && late {
                self.enter(Stage::Closing, now);
            }
            return;
        };
        self.live.absent_since = None;
        if work.claim != Claim::Runner(runner.id) || runner.name != work.runner_name {
            self.block(Reason::RegistrationMismatch, now);
            return;
        }
        self.live.busy = runner.busy;
        if runner.busy {
            self.live.missed = 0;
            work.outcome = Outcome::Served;
        }
        match work.stage {
            // A job arrived without the acceptance label. Let it finish.
            Stage::HandedOver if runner.busy => self.enter(Stage::Closing, now),
            Stage::HandedOver if runner.online => {
                work.opened = true;
                self.enter(Stage::Opening, now);
            }
            Stage::HandedOver if late => self.enter(Stage::Closing, now),
            Stage::Retiring if runner.busy => {
                self.live.notice = Some(Reason::RegistrationBusy);
            }
            // GitHub may still be removing a runner that finished a job.
            Stage::Retiring if work.opened && !work.removing && !settled => {}
            Stage::Closing | Stage::Retiring if !runner.busy => {
                work.removing = true;
                self.live.removable = true;
                self.live.notice = None;
                self.live.call_at = now;
            }
            _ => {}
        }
    }

    /// The worker and its registration are gone. Free the slot.
    fn release(&mut self, now: Duration) {
        let Phase::Occupied(work) = &self.record.phase else {
            return;
        };
        match work.outcome {
            Outcome::Served => self.record.failures = 0,
            Outcome::Withdrawn => {}
            Outcome::NoJob => self.record.failures += 1,
        }
        self.record.phase = Phase::Idle;
        let wait = now + retry_delay(self.record.failures);
        self.live = Live {
            since: now,
            ready_at: self.live.ready_at.max(wait),
            ..Live::default()
        };
        self.promote();
        if self.record.failures >= limits::MAX_FAILURES {
            self.block(Reason::TooManyFailures, now);
        }
    }

    fn enter(&mut self, stage: Stage, now: Duration) {
        let Some(work) = self.work_mut() else {
            return;
        };
        work.stage = stage;
        self.live = Live {
            since: now,
            probe_at: now,
            call_at: now.max(if self.live.missed > 0 {
                self.live.call_at
            } else {
                now
            }),
            ready_at: self.live.ready_at,
            missed: self.live.missed,
            missing: self.live.missing,
            confirmed: self.live.confirmed,
            busy: self.live.busy,
            closed: self.live.closed,
            ..Live::default()
        };
    }

    fn block(&mut self, reason: Reason, now: Duration) {
        let work = match std::mem::replace(&mut self.record.phase, Phase::Idle) {
            Phase::Idle => None,
            Phase::Occupied(work) => Some(work),
            Phase::Blocked { work, .. } => work,
        };
        self.record.phase = Phase::Blocked { reason, work };
        self.live = Live {
            since: now,
            closed: self.live.closed,
            ..Live::default()
        };
    }

    fn answered(&mut self, action: Action, now: Duration) {
        // Each of these calls only leads to the one that fails, so its success
        // must not shorten the wait.
        let leads = matches!(
            (action, self.live.missing),
            (Action::List, Some(Action::Check)) | (Action::Inspect, Some(Action::Remove))
        );
        if !leads {
            self.live.missed = 0;
        }
        self.live.confirmed = true;
        self.live.call_at = now + limits::POLL;
    }

    fn miss(&mut self, action: Action, error: Unavailable, now: Duration) {
        self.live.missing = Some(action);
        self.live.missed = self.live.missed.saturating_add(1);
        let wait = retry_delay(self.live.missed).max(error.retry_after.unwrap_or_default());
        self.live.call_at = now + wait;
    }

    fn work_mut(&mut self) -> Option<&mut Work> {
        match &mut self.record.phase {
            Phase::Occupied(work) => Some(work),
            Phase::Idle | Phase::Blocked { .. } => None,
        }
    }

    pub fn status(&self) -> Status {
        let (live, record) = (&self.live, &self.record);
        let work = record.work();
        let state = match &record.phase {
            Phase::Blocked { .. } => State::Blocked,
            Phase::Idle if record.paused => State::Paused,
            Phase::Idle if record.failures > 0 => State::Waiting,
            Phase::Idle => State::Ready,
            Phase::Occupied(work) => match work.stage {
                Stage::Retiring => State::Retiring,
                Stage::Closing => State::Draining,
                Stage::Accepting if live.busy => State::Busy,
                Stage::Accepting => State::Accepting,
                _ => State::Preparing,
            },
        };
        let admission = match work {
            Some(work)
                if work.opened && work.claim != Claim::None && !live.closed && !live.gone =>
            {
                if state == State::Accepting
                    && live.confirmed
                    && live.missed == 0
                    && live.absent_since.is_none()
                {
                    Admission::Open
                } else {
                    Admission::Unknown
                }
            }
            _ => Admission::Closed,
        };
        let unreachable = (live.missed > 0).then_some(Reason::GitHubUnavailable);
        Status {
            state,
            admission,
            occupied: work.is_some(),
            reason: match &record.phase {
                Phase::Blocked { reason, .. } => Some(*reason),
                _ => live.notice.or(unreachable),
            },
            work_number: work.map(|work| work.number),
        }
    }
}

fn at(time: Duration, now: Duration, action: Action) -> Step {
    if now >= time {
        Step::Act(action)
    } else {
        Step::Until(time)
    }
}

/// Zero without a failure, then doubling up to the limit.
fn retry_delay(failures: u32) -> Duration {
    match failures.checked_sub(1) {
        None => Duration::ZERO,
        Some(doublings) => limits::FIRST_RETRY
            .saturating_mul(1 << doublings.min(16))
            .min(limits::LONGEST_RETRY),
    }
}
