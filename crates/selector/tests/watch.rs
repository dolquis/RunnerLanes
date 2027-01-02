//! Races between a selection and the start of a job, on a scripted clock.

mod common;

use common::*;
use runnerlanes_selector::watch::{Job, Lookup, Verdict, Watched, START_LIMIT};
use runnerlanes_selector::Setup;
use std::time::Duration;

const fn s(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

const WATCHED: Watched = Watched {
    run: 1,
    attempt: 1,
    head: "aaa",
    check: "linux",
    queued: false,
    selected_at: s(100),
};
const JOB: Job = Job {
    check: "linux",
    status: "queued",
    conclusion: None,
    created_at: s(100),
};
const LATE: Lookup = Lookup {
    at: s(1000),
    run: 1,
    attempt: 1,
    head: "aaa",
    conclusion: None,
    latest_head: Some("aaa"),
    jobs: &[JOB],
};
const NOTIFY: Verdict = Verdict::NotStarted { notify: true };
const PASSED: Verdict = Verdict::Finished { passed: true };
const FAILED: Verdict = Verdict::Finished { passed: false };

fn judge(lookup: Lookup) -> Verdict {
    WATCHED.judge(Some(&lookup), false)
}

fn with(status: &str, conclusion: Option<&str>) -> Verdict {
    let jobs = [Job {
        status,
        conclusion,
        ..JOB
    }];
    judge(Lookup {
        jobs: &jobs,
        ..LATE
    })
}

#[test]
fn a_person_is_told_once_and_only_after_the_limit() {
    assert_eq!(START_LIMIT, s(90));
    for (at, verdict) in [
        (s(99), Verdict::Waiting),
        (s(189), Verdict::Waiting),
        (s(190) - ms(1), Verdict::Waiting),
        (s(190), NOTIFY),
    ] {
        assert_eq!(judge(Lookup { at, ..LATE }), verdict, "{at:?}");
    }
    assert_eq!(
        WATCHED.judge(Some(&LATE), true),
        Verdict::NotStarted { notify: false }
    );
}

#[test]
fn the_limit_begins_with_the_later_of_selection_and_job() {
    for (selected_at, created_at, at, verdict) in [
        (s(100), s(300), s(389), Verdict::Waiting),
        (s(100), s(300), s(390), NOTIFY),
        (s(300), s(100), s(389), Verdict::Waiting),
        (s(300), s(100), s(390), NOTIFY),
    ] {
        let watched = Watched {
            selected_at,
            ..WATCHED
        };
        let jobs = [Job { created_at, ..JOB }];
        let lookup = Lookup {
            at,
            jobs: &jobs,
            ..LATE
        };
        assert_eq!(watched.judge(Some(&lookup), false), verdict, "{at:?}");
    }
}

#[test]
fn a_check_behind_other_work_is_never_reported_as_not_started() {
    let watched = Watched {
        queued: true,
        ..WATCHED
    };
    let soon = Lookup { at: s(150), ..LATE };
    assert_eq!(watched.judge(Some(&soon), false), Verdict::Waiting);
    assert_eq!(watched.judge(Some(&LATE), false), Verdict::BehindWork);
}

#[test]
fn a_job_that_started_or_ended_keeps_its_result() {
    for (status, conclusion, verdict) in [
        ("in_progress", None, Verdict::Started),
        ("completed", Some("success"), PASSED),
        ("completed", Some("failure"), FAILED),
        ("completed", Some("timed_out"), FAILED),
        ("completed", Some("skipped"), FAILED),
        ("completed", Some("cancelled"), Verdict::Canceled),
        ("waiting", None, Verdict::NotReady),
        ("pending", None, Verdict::NotReady),
        ("requested", None, Verdict::NotReady),
        ("queued", None, NOTIFY),
    ] {
        assert_eq!(with(status, conclusion), verdict, "{status} {conclusion:?}");
    }
    assert_eq!(judge(Lookup { jobs: &[], ..LATE }), Verdict::NotReady);
}

#[test]
fn other_jobs_of_the_run_do_not_count() {
    let other = Job {
        check: "lint",
        status: "completed",
        conclusion: Some("failure"),
        ..JOB
    };
    for (jobs, verdict) in [
        (&[other, JOB][..], NOTIFY),
        (&[JOB, other], NOTIFY),
        (&[other], Verdict::NotReady),
    ] {
        assert_eq!(judge(Lookup { jobs, ..LATE }), verdict, "{jobs:?}");
    }
}

#[test]
fn a_contradiction_proves_nothing() {
    assert_eq!(WATCHED.judge(None, false), Verdict::Unknown);
    for (status, conclusion) in [
        ("completed", None),
        ("queued", Some("success")),
        ("in_progress", Some("cancelled")),
        ("Queued", None),
        ("", None),
    ] {
        assert_eq!(with(status, conclusion), Verdict::Unknown, "{status}");
    }
    for lookup in [
        Lookup { run: 2, ..LATE },
        Lookup { attempt: 0, ..LATE },
        Lookup {
            head: "bbb",
            ..LATE
        },
        Lookup {
            jobs: &[JOB, JOB],
            ..LATE
        },
        Lookup {
            conclusion: Some("failure"),
            ..LATE
        },
        Lookup {
            conclusion: Some("success"),
            jobs: &[],
            ..LATE
        },
    ] {
        assert_eq!(judge(lookup), Verdict::Unknown, "{lookup:?}");
    }
}

// The person who reads "superseded" or "canceled" could think that nothing runs.
#[test]
fn a_started_job_is_not_hidden_by_what_happened_to_its_run() {
    let started = [Job {
        status: "in_progress",
        ..JOB
    }];
    let changed = Lookup {
        conclusion: Some("cancelled"),
        latest_head: Some("bbb"),
        ..LATE
    };
    assert_eq!(judge(changed), Verdict::Canceled);
    // Before the limit as well
    let soon = Lookup {
        at: JOB.created_at,
        ..changed
    };
    assert_eq!(judge(soon), Verdict::Canceled);
    assert_eq!(
        judge(Lookup {
            conclusion: None,
            ..soon
        }),
        Verdict::Superseded
    );
    assert_eq!(
        judge(Lookup {
            jobs: &started,
            ..changed
        }),
        Verdict::Started
    );
}

#[test]
fn a_run_without_a_pull_request_has_no_newer_commit() {
    for (latest_head, verdict) in [
        (None, NOTIFY),
        (Some("aaa"), NOTIFY),
        (Some("bbb"), Verdict::Superseded),
    ] {
        assert_eq!(
            judge(Lookup {
                latest_head,
                ..LATE
            }),
            verdict
        );
    }
}

/// One machine with one runner, and the runs that compete for it. GitHub gives
/// an idle online runner the oldest job in the queue.
struct World {
    now: Duration,
    awake: bool,
    setup: Setup<'static>,
    runs: Vec<Run>,
}

struct Run {
    head: &'static str,
    latest_head: &'static str,
    attempt: u32,
    local: bool,
    selected_at: Duration,
    status: &'static str,
    conclusion: Option<&'static str>,
}

impl World {
    fn new() -> Self {
        Self {
            now: s(1000),
            awake: true,
            setup: setup(&[LINUX]),
            runs: Vec::new(),
        }
    }

    fn working(&self) -> bool {
        let mut runs = self.runs.iter();
        runs.any(|run| run.local && run.status == "in_progress")
    }

    /// What the real selector decides about the machine as it is now.
    fn select(&self) -> String {
        let mut runner = pc_linux();
        if self.working() {
            runner = busy(runner);
        }
        if !self.awake {
            runner = offline(runner);
        }
        show(&listed(&self.setup, AUTO, &[page(&[runner])])).remove(0)
    }

    /// Queue the job of a pull request and return what the caller watches.
    fn open(&mut self, route: &str, head: &'static str) -> Watched<'static> {
        self.runs.push(Run {
            head,
            latest_head: head,
            attempt: 1,
            local: route == "linux=pc-linux:assigned",
            selected_at: self.now,
            status: "queued",
            conclusion: None,
        });
        Watched {
            run: self.runs.len() as u64 - 1,
            attempt: 1,
            head,
            check: "linux",
            queued: false,
            selected_at: self.now,
        }
    }

    fn advance(&mut self, seconds: u64) {
        self.now += s(seconds);
        let free = self.awake && !self.working();
        let mut queue = self.runs.iter_mut().filter(|run| run.status == "queued");
        if let Some(run) = queue.find(|run| run.local).filter(|_| free) {
            run.status = "in_progress";
        }
    }

    fn run(&mut self, watched: &Watched<'_>) -> &mut Run {
        &mut self.runs[watched.run as usize]
    }

    fn end(&mut self, watched: &Watched<'_>, conclusion: &'static str) {
        let run = self.run(watched);
        run.status = "completed";
        run.conclusion = Some(conclusion);
    }

    fn look(&self, watched: &Watched<'_>) -> Verdict {
        let run = &self.runs[watched.run as usize];
        let jobs = [Job {
            check: "linux",
            status: run.status,
            conclusion: run.conclusion,
            created_at: run.selected_at,
        }];
        let lookup = Lookup {
            at: self.now,
            run: watched.run,
            attempt: run.attempt,
            head: run.head,
            conclusion: run.conclusion,
            latest_head: Some(run.latest_head),
            jobs: &jobs,
        };
        watched.judge(Some(&lookup), false)
    }
}

#[test]
fn two_pull_requests_choose_the_same_slot_and_one_waits() {
    let mut world = World::new();
    let routes = [world.select(), world.select()];
    assert_eq!(routes, ["linux=pc-linux:assigned"; 2]);
    let first = world.open(&routes[0], "aaa");
    let second = world.open(&routes[1], "bbb");
    world.advance(1);
    assert_eq!(world.look(&first), Verdict::Started);
    assert_eq!(world.look(&second), Verdict::Waiting);
    // A later selection sees the busy machine.
    assert_eq!(world.select(), "linux=hosted-linux:not_accepting");
    world.advance(89);
    assert_eq!(world.look(&first), Verdict::Started);
    assert_eq!(world.look(&second), NOTIFY);
    // The notified job can still start before the person acts.
    world.end(&first, "success");
    world.advance(1);
    assert_eq!(world.look(&first), PASSED);
    assert_eq!(world.look(&second), Verdict::Started);
}

#[test]
fn sleep_before_the_start_is_noticed_and_sleep_after_it_is_not_a_late_start() {
    let mut world = World::new();
    let route = world.select();
    let before = world.open(&route, "aaa");
    world.awake = false;
    world.advance(90);
    assert_eq!(world.look(&before), NOTIFY);
    world.awake = true;
    world.advance(1);
    assert_eq!(world.look(&before), Verdict::Started);
    world.awake = false;
    world.advance(600);
    assert_eq!(world.look(&before), Verdict::Started);
    // GitHub gives up on the lost runner. That is a failure like any other.
    world.end(&before, "failure");
    assert_eq!(world.look(&before), FAILED);
}

#[test]
fn a_canceled_check_is_not_reported_as_not_started() {
    let mut world = World::new();
    world.awake = false;
    let canceled = world.open("linux=pc-linux:assigned", "aaa");
    world.advance(30);
    world.end(&canceled, "cancelled");
    world.advance(600);
    assert_eq!(world.look(&canceled), Verdict::Canceled);
}

#[test]
fn a_new_commit_replaces_a_waiting_check_but_not_a_working_one() {
    let mut world = World::new();
    let route = world.select();
    let working = world.open(&route, "aaa");
    world.advance(1);
    let waiting = world.open(&route, "bbb");
    world.advance(600);
    for (watched, verdict) in [(working, Verdict::Started), (waiting, NOTIFY)] {
        assert_eq!(world.look(&watched), verdict);
    }
    world.run(&working).latest_head = "ccc";
    world.run(&waiting).latest_head = "ddd";
    assert_eq!(world.look(&working), Verdict::Started);
    assert_eq!(world.look(&waiting), Verdict::Superseded);
}

#[test]
fn another_attempt_is_not_mistaken_for_the_watched_one() {
    let mut world = World::new();
    world.awake = false;
    let first = world.open("linux=pc-linux:assigned", "aaa");
    world.advance(90);
    assert_eq!(world.look(&first), NOTIFY);
    world.end(&first, "cancelled");
    let now = world.now;
    let run = world.run(&first);
    (run.attempt, run.status, run.conclusion) = (2, "queued", None);
    run.selected_at = now;
    world.advance(600);
    assert_eq!(world.look(&first), Verdict::OtherAttempt);
}
