//! Tell a local check that never started from one that needs no help.
//!
//! A route does not reserve a runner. Another run can take it first, or the
//! machine can go to sleep. The caller looks the check up again, and
//! [`Watched::judge`] says what the answer proves. Only
//! [`Verdict::NotStarted`] may lead a person to a rerun. This module never asks
//! for one. It has no clock, network access or credential.

use std::time::Duration;

/// Time without a start after which a person should look. GitHub gives a runner
/// [60 seconds] to pick up a job before the job returns to the queue, so this
/// leaves time for that to happen once.
///
/// [60 seconds]: https://docs.github.com/en/actions/reference/runners/self-hosted-runners
pub const START_LIMIT: Duration = Duration::from_secs(90);

/// A check that the selector sent to a local runner. Every time in this module
/// is the time since one fixed moment on GitHub's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Watched<'a> {
    pub run: u64,
    pub attempt: u32,
    /// Head commit of the run.
    pub head: &'a str,
    pub check: &'a str,
    /// The selector's reason was `queued` and not `assigned`.
    pub queued: bool,
    pub selected_at: Duration,
}

/// What one complete lookup returned, with words as GitHub spells them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lookup<'a> {
    /// The response's own date.
    pub at: Duration,
    pub run: u64,
    /// The latest attempt of the run.
    pub attempt: u32,
    /// Head commit of the run.
    pub head: &'a str,
    pub conclusion: Option<&'a str>,
    /// Head commit of the pull request now. `None` if the run has none.
    pub latest_head: Option<&'a str>,
    /// The jobs of the latest attempt.
    pub jobs: &'a [Job<'a>],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Job<'a> {
    pub check: &'a str,
    pub status: &'a str,
    pub conclusion: Option<&'a str>,
    pub created_at: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The lookup failed or contradicts itself. Look again.
    Unknown,
    /// The run was started again. Its new attempt has its own routes.
    OtherAttempt,
    /// Somebody canceled the check. Keep that result.
    Canceled,
    /// A runner has the job. It may already have had effects.
    Started,
    /// The job has ended. A failure is the check's result, whatever caused it.
    Finished { passed: bool },
    /// The pull request has a newer commit with its own run.
    Superseded,
    /// The job does not exist yet, or GitHub holds it back from the queue.
    NotReady,
    /// The job is in the queue, but the limit has not passed.
    Waiting,
    /// The selector put the check behind other work. Waiting is no fault.
    BehindWork,
    /// The limit has passed. `notify` is true only for the first time.
    NotStarted { notify: bool },
}

impl Watched<'_> {
    /// Judge a lookup. `None` means that it failed or was incomplete.
    /// `notified` tells whether a person already knows about this attempt.
    pub fn judge(&self, lookup: Option<&Lookup<'_>>, notified: bool) -> Verdict {
        let Some(now) = lookup.filter(|l| l.run == self.run && l.attempt >= self.attempt) else {
            return Verdict::Unknown;
        };
        if now.attempt > self.attempt {
            return Verdict::OtherAttempt;
        }
        let mut jobs = now.jobs.iter().filter(|job| job.check == self.check);
        let job = jobs.next();
        if now.head != self.head || jobs.next().is_some() {
            return Verdict::Unknown;
        }
        // A started job comes before everything that is known about the run. It
        // can still be working after a cancellation or a newer commit.
        let queued = match job.map(|job| (job.status, job.conclusion)) {
            Some(("completed", Some("cancelled"))) => return Verdict::Canceled,
            Some(("completed", Some(conclusion))) => {
                let passed = conclusion == "success";
                return Verdict::Finished { passed };
            }
            Some(("in_progress", None)) => return Verdict::Started,
            Some(("queued", None)) => true,
            Some(("waiting" | "pending" | "requested", None)) | None => false,
            Some(_) => return Verdict::Unknown,
        };
        match now.conclusion {
            None => {}
            Some("cancelled") => return Verdict::Canceled,
            // A run cannot end while one of its jobs has not started.
            Some(_) => return Verdict::Unknown,
        }
        if now.latest_head.is_some_and(|latest| latest != self.head) {
            return Verdict::Superseded;
        }
        let Some(job) = job.filter(|_| queued) else {
            return Verdict::NotReady;
        };
        if now.at.saturating_sub(self.waits_since(job)) < START_LIMIT {
            Verdict::Waiting
        } else if self.queued {
            Verdict::BehindWork
        } else {
            Verdict::NotStarted { notify: !notified }
        }
    }

    /// When the limit begins. A check that needs another one gets its job long
    /// after the selection.
    fn waits_since(&self, job: &Job<'_>) -> Duration {
        self.selected_at.max(job.created_at)
    }
}
