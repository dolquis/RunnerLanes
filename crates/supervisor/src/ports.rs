//! Interfaces to GitHub, the operating system, storage and time.

use crate::state::{Record, Work, WorkerId};
use runnerlanes_guard::handoff::JitConfig;
use runnerlanes_guard::trust::Eligible;
use std::io::Write;
use std::time::{Duration, Instant};

/// GitHub could not answer, or refused to. Nothing is known about the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unavailable {
    /// Wait that GitHub asked for, if any.
    pub retry_after: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterError {
    /// GitHub answered that it created nothing.
    NotCreated { retry_after: Option<Duration> },
    /// A runner with this name exists. It is never replaced.
    NameTaken,
    /// No usable answer arrived. The registration may exist.
    Uncertain,
}

/// A registration as GitHub reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runner {
    pub id: u64,
    pub name: String,
    pub online: bool,
    pub busy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// Accepted, or the registration did not exist.
    Accepted,
    /// Refused, as GitHub can do while the runner has a job.
    Refused,
}

/// A repository as GitHub reports it. A missing field is unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    /// Origin of the API that answered and that will receive the registration.
    pub api_origin: String,
    pub id: Option<u64>,
    pub visibility: Option<String>,
}

/// Runner registrations of one repository at a time.
pub trait Registrar {
    /// Read the repository again. Never answer from a cache.
    fn repository(&mut self, repository: u64) -> Result<Repository, Unavailable>;

    /// Create a just-in-time configuration for `work`, with its runner name and
    /// purpose label. Leave the acceptance label out.
    fn register(
        &mut self,
        work: &Work,
        eligible: &Eligible<'_>,
    ) -> Result<(u64, JitConfig), RegisterError>;

    /// `None` means that GitHub answered "not found". A credential that lost
    /// its access gets the same answer, so this alone proves nothing.
    fn inspect(&mut self, repository: u64, runner: u64) -> Result<Option<Runner>, Unavailable>;

    /// Every registration. Return an error unless all pages arrived and agree.
    fn list(&mut self, repository: u64) -> Result<Vec<Runner>, Unavailable>;

    /// Add the label. Adding it again succeeds.
    fn open(&mut self, repository: u64, runner: u64, label: &str) -> Result<(), Unavailable>;

    /// Remove the label. Succeed if the label or the runner does not exist.
    fn close(&mut self, repository: u64, runner: u64, label: &str) -> Result<(), Unavailable>;

    fn remove(&mut self, repository: u64, runner: u64) -> Result<Removal, Unavailable>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartError {
    /// The work area exists, so the number was used before. Nothing started.
    AreaExists,
    /// The launcher did not start, or it is ending without a configuration. A
    /// work area that this call created was deleted again.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    Alive,
    /// The launcher, the runner and every process they started have ended.
    Gone,
    /// The evidence is missing or contradictory. For example, the process ID
    /// exists with another start time.
    Unknown,
}

/// The accounts, directories and processes of workers on this machine.
///
/// There is no operation that ends a worker.
pub trait WorkerHost {
    /// The launcher's standard input. Dropping it before a configuration was
    /// written makes the launcher exit without starting a runner.
    type Input: Write;

    /// Create the work area, fail if it exists, and start the launcher. The
    /// launcher has to start the runner with a
    /// [`JobHook`](runnerlanes_guard::handoff::JobHook) that refuses jobs by
    /// [`evaluate_job`](runnerlanes_guard::trust::evaluate_job).
    fn start(
        &mut self,
        work: &Work,
        eligible: &Eligible<'_>,
    ) -> Result<(WorkerId, Self::Input), StartError>;

    /// Look for the worker. Without an ID, look for any process that belongs to
    /// the work number. Report [`Liveness::Unknown`] if that is impossible.
    fn probe(&mut self, number: u64, worker: Option<&WorkerId>) -> Liveness;

    /// Delete the work area. Succeed if it does not exist. Called only for a
    /// number that [`start`](Self::start) accepted, after the worker is gone.
    fn clean(&mut self, number: u64) -> Result<(), CleanFailed>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanFailed;

/// Durable storage for the record. `save` returns after the whole record is
/// stored, and a failure leaves the previous one readable.
pub trait Store {
    type Error;

    fn save(&mut self, record: &Record) -> Result<(), Self::Error>;
}

/// Time since an arbitrary start. It never goes back.
pub trait Clock {
    fn now(&self) -> Duration;
}

pub struct SystemClock(Instant);

impl Default for SystemClock {
    fn default() -> Self {
        Self(Instant::now())
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}
