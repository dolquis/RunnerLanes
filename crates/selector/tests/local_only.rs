//! Local-only mode: queueing, waiting and visible failure.

mod common;

use common::*;
use runnerlanes_planner::{Check, CheckRoute, Environment, Policy, Target::*};
use runnerlanes_selector::*;
use std::time::Duration;

const SECOND: Check = Check {
    id: "second",
    ..WINDOWS
};
const PC_ONLY: Check = Check {
    id: "pc-only",
    candidates: &["pc-windows"],
    ..WINDOWS
};

#[test]
fn checks_beyond_the_free_machines_queue_behind_the_least_work() {
    let setup = setup(&[WINDOWS, SECOND, PC_ONLY, FIXED]);
    let outcome = admitted(
        &setup,
        Mode::LocalOnly,
        &[page(&[pc_windows(), box_windows()])],
    );
    assert_eq!(
        show(&outcome),
        [
            "windows=box-windows:assigned",
            "second=pc-windows:assigned",
            "pc-only=pc-windows:queued",
            "fixed=hosted-linux:no_candidate",
        ]
    );
    let outcome = admitted(
        &setup,
        Mode::LocalOnly,
        &[page(&[pc_windows(), busy(box_windows())])],
    );
    let queued = show(&outcome)
        .iter()
        .filter(|s| s.ends_with(":queued"))
        .count();
    assert_eq!(queued, 2);
    assert_eq!(outcome.did, [Did::Fetched(1)]);
}

#[test]
fn work_in_progress_counts_when_queues_are_balanced() {
    let make = |id| Check { id, ..WINDOWS };
    let setup = setup(Vec::leak(["a", "b", "c"].map(make).into()));
    let listing = page(&[pc_windows(), busy(box_windows())]);
    let outcome = admitted(&setup, Mode::LocalOnly, &[listing]);
    assert_eq!(
        show(&outcome),
        [
            "a=pc-windows:assigned",
            "b=pc-windows:queued",
            "c=box-windows:queued"
        ]
    );
}

#[test]
fn a_later_combination_wins_if_more_checks_start_at_once() {
    // The PC lists its guest first, but the box can serve Linux as well.
    let bindings = Vec::leak(vec![
        bind("pc-linux", "pc", "pc-wsl"),
        bind("pc-windows", "pc", "pc-win"),
        bind("box-linux", "box", "box-wsl"),
        bind("tower-windows", "tower", "tower-win"),
    ]);
    const WIN: &[&str] = &["pc-windows", "tower-windows"];
    let windows = Check {
        candidates: WIN,
        ..WINDOWS
    };
    let second = Check {
        candidates: WIN,
        ..SECOND
    };
    let linux = Check {
        candidates: &["pc-linux", "box-linux"],
        ..LINUX
    };
    let policy = Policy {
        candidates: Vec::leak(vec![
            env("pc-linux", LinuxX64),
            env("pc-windows", WindowsX64),
            env("box-linux", LinuxX64),
            env("tower-windows", WindowsX64),
        ]),
        ..policy(Vec::leak(vec![windows, second, linux]))
    };
    let setup = Setup::new(policy, bindings, DEFAULT_LOCAL_WAIT).unwrap();
    let all = [
        pc_linux(),
        pc_windows(),
        runner(4, "Linux", "X64", "box-wsl"),
        runner(5, "Windows", "X64", "tower-win"),
    ];
    let outcome = admitted(&setup, Mode::LocalOnly, &[page(&all)]);
    assert!(show(&outcome).iter().all(|s| s.ends_with(":assigned")));
}

#[test]
fn a_busy_runner_is_chosen_and_reported_as_queued() {
    let setup = setup(&[LINUX]);
    let outcome = admitted(&setup, Mode::LocalOnly, &[page(&[busy(pc_linux())])]);
    assert_eq!(show(&outcome), ["linux=pc-linux:queued"]);
    assert_eq!(outcome.did, [Did::Fetched(1)]);
}

#[test]
fn checks_without_candidates_stay_hosted_without_a_listing() {
    let outcome = run(&setup(&[FIXED]), Mode::LocalOnly, ADMITTED, &[]);
    assert_eq!(show(&outcome), ["fixed=hosted-linux:no_candidate"]);
}

#[test]
fn two_environments_of_one_machine_are_never_mixed() {
    // No state of the machine can serve both, so there is nothing to wait for.
    let outcome = run(&setup(&[PC_ONLY, LINUX]), Mode::LocalOnly, ADMITTED, &[]);
    assert_eq!(outcome.result, Err(Failure::Unplaceable));

    // The guest is needed, so Windows moves to the other machine.
    let all = page(&[pc_windows(), pc_linux(), box_windows()]);
    let outcome = admitted(&setup(&[WINDOWS, SECOND, LINUX]), Mode::LocalOnly, &[all]);
    assert_eq!(
        show(&outcome),
        [
            "windows=box-windows:assigned",
            "second=box-windows:queued",
            "linux=pc-linux:assigned",
        ]
    );

    let other = Access::Admitted { repository: 8 };
    let outcome = run(&setup(&[LINUX]), Mode::LocalOnly, other, &[]);
    assert_eq!(outcome.result, Err(Failure::Unplaceable));
}

#[test]
fn unavailable_runners_are_awaited_up_to_the_limit() {
    let setup = setup(&[LINUX]);
    let ready = page(&[pc_windows(), pc_linux()]);
    for state in [
        page(&[pc_windows()]),
        page(&[offline(pc_linux())]),
        page(&[closed(pc_linux())]),
        // The machine is running its other environment.
        page(&[busy(pc_windows()), pc_linux()]),
        page(&[busy(pc_windows()), busy(pc_linux())]),
    ] {
        let outcome = admitted(&setup, Mode::LocalOnly, &[state, state, ready]);
        assert_eq!(show(&outcome), ["linux=pc-linux:assigned"]);
        let waits = [Did::Waited(LOCAL_INTERVAL); 2];
        assert_eq!(
            outcome.did,
            [
                Did::Fetched(1),
                waits[0],
                Did::Fetched(1),
                waits[1],
                Did::Fetched(1)
            ]
        );

        let outcome = admitted(&setup, Mode::LocalOnly, &[state]);
        assert_eq!(outcome.result, Err(Failure::LocalUnavailable));
        assert!(outcome.elapsed <= DEFAULT_LOCAL_WAIT);
        assert!(outcome.elapsed + LOCAL_INTERVAL >= DEFAULT_LOCAL_WAIT);
    }
}

#[test]
fn the_wait_limit_holds_for_slow_replies_and_every_setting() {
    for wait in [4, 5, 17, 60].map(Duration::from_secs) {
        let setup = Setup::new(policy(&[LINUX]), BINDINGS, wait).unwrap();
        for time in (0..=2500).step_by(250) {
            let script = [(ms(time), page(&[]))];
            let outcome = run(&setup, Mode::LocalOnly, ADMITTED, &script);
            assert!(outcome.elapsed <= wait);
            assert!(outcome.result.is_err());
        }
    }
}

#[test]
fn a_failed_repeat_is_an_error_even_after_a_complete_listing() {
    let script = [page(&[]), Reply::Disconnected];
    let outcome = admitted(&setup(&[LINUX]), Mode::LocalOnly, &script);
    let unavailable = Failure::Unreadable(Unreadable::Unavailable);
    assert_eq!(outcome.result, Err(unavailable));
}

fn leak(text: String) -> &'static str {
    String::leak(text)
}

/// `count` machines with two environments each, and one check for the first.
fn wide(count: usize) -> Setup<'static> {
    let mut candidates: Vec<Environment> = Vec::new();
    let mut bindings = Vec::new();
    for n in 0..count {
        for (suffix, target) in [("win", WindowsX64), ("wsl", LinuxX64)] {
            let id = leak(format!("m{n}-{suffix}"));
            candidates.push(env(id, target));
            bindings.push(bind(id, leak(format!("m{n}")), id));
        }
    }
    let ids: &'static [&str] = Vec::leak(candidates.iter().map(|c| c.id).collect());
    let windows = Check {
        candidates: ids,
        ..WINDOWS
    };
    let linux = Check {
        candidates: ids,
        ..LINUX
    };
    let policy = Policy {
        candidates: Vec::leak(candidates),
        checks: Vec::leak(vec![windows, linux]),
        ..policy(&[])
    };
    Setup::new(policy, Vec::leak(bindings), DEFAULT_LOCAL_WAIT).unwrap()
}

#[test]
fn the_search_is_bounded_and_automatic_mode_is_not_limited_by_it() {
    assert_eq!(1 << 12, MAX_COMBINATIONS);
    let ready: Vec<_> = (0..12)
        .map(|n| runner(n, "Windows", "X64", leak(format!("m{n}-win"))))
        .chain((0..12).map(|n| runner(50 + n, "Linux", "X64", leak(format!("m{n}-wsl")))))
        .collect();
    let outcome = admitted(&wide(12), Mode::LocalOnly, &[page(&ready)]);
    assert!(show(&outcome).iter().all(|s| s.ends_with(":assigned")));
    let outcome = run(&wide(13), Mode::LocalOnly, ADMITTED, &[]);
    assert_eq!(outcome.result, Err(Failure::TooManyCombinations));
    let outcome = admitted(&wide(13), Mode::Auto, &[Reply::Disconnected]);
    assert!(outcome.result.is_ok());
}

// State of one registration in the exhaustive comparison.
const STATES: usize = 4;

fn observed(runner: Runner<'static>, state: usize) -> Option<Runner<'static>> {
    match state {
        0 => Some(runner),
        1 => Some(busy(runner)),
        2 => Some(closed(runner)),
        _ => None,
    }
}

/// Try every assignment of checks to runners. Return the largest number of
/// checks that start at once, or `None` if some check has no place.
fn exhaustive(checks: &[Check], states: [usize; 3]) -> Option<usize> {
    const IDS: [&str; 3] = ["pc-windows", "pc-linux", "box-windows"];
    const MACHINES: [usize; 3] = [0, 0, 1];
    let mut best = None;
    for number in 0..3_usize.pow(checks.len() as u32) {
        let pick = |check: usize| number / 3_usize.pow(check as u32) % 3;
        let picks: Vec<usize> = (0..checks.len()).map(pick).collect();
        let allowed = picks.iter().zip(checks).all(|(&slot, check)| {
            let other = |s: usize| s != slot && MACHINES[s] == MACHINES[slot];
            check.candidates.contains(&IDS[slot])
                && states[slot] <= 1
                && !(0..3).any(|s| other(s) && (states[s] == 1 || picks.contains(&s)))
        });
        if allowed {
            let starts = (0..3).filter(|s| states[*s] == 0 && picks.contains(s));
            best = best.max(Some(starts.count()));
        }
    }
    best
}

#[test]
fn placement_matches_an_exhaustive_search() {
    let kinds = [WINDOWS, LINUX, PC_ONLY];
    let (mut placed, mut failed) = (0, 0);
    for size in 1..=3_u32 {
        for number in 0..kinds.len().pow(size) {
            let make = |slot: u32| Check {
                id: ["a", "b", "c"][slot as usize],
                ..kinds[number / kinds.len().pow(slot) % kinds.len()]
            };
            let checks: &'static [Check] = Vec::leak((0..size).map(make).collect());
            let setup = setup(checks);
            for state in 0..STATES.pow(3) {
                let states = [state % 4, state / 4 % 4, state / 16];
                let all = [pc_windows(), pc_linux(), box_windows()];
                let seen = all.into_iter().zip(states);
                let seen: Vec<_> = seen.filter_map(|(r, s)| observed(r, s)).collect();
                let outcome = admitted(&setup, Mode::LocalOnly, &[page(&seen)]);

                let expected = exhaustive(checks, states);
                let Ok(choices) = &outcome.result else {
                    assert_eq!(expected, None, "{checks:?} {states:?}");
                    let possible = exhaustive(checks, [0; 3]).is_some();
                    let waited = outcome.did.len() > 1;
                    assert_eq!(waited, possible);
                    failed += 1;
                    continue;
                };
                let count = |reason: &str| {
                    let same = |c: &&Choice| c.reason.to_string() == reason;
                    choices.iter().filter(same).count()
                };
                assert_eq!(Some(count("assigned")), expected, "{checks:?} {states:?}");
                assert_eq!(count("assigned") + count("queued"), checks.len());
                // The routes themselves must be valid, not only their number.
                let routes: Vec<&str> = choices
                    .iter()
                    .map(|choice| match choice.route {
                        CheckRoute::Local(id) => id,
                        CheckRoute::Hosted(id) => panic!("{id} is hosted"),
                    })
                    .collect();
                assert!(!(routes.contains(&"pc-windows") && routes.contains(&"pc-linux")));
                for (route, check) in routes.iter().zip(checks) {
                    assert!(check.candidates.contains(route));
                }
                placed += 1;
            }
        }
    }
    assert!(placed > 100 && failed > 100, "{placed} {failed}");
}

#[test]
fn priority_decides_who_starts_first() {
    let urgent = Check {
        priority: 9,
        ..PC_ONLY
    };
    let low = Check {
        id: "low",
        ..PC_ONLY
    };
    let setup = setup(Vec::leak(vec![low, urgent]));
    let outcome = admitted(&setup, Mode::LocalOnly, &[page(&[pc_windows()])]);
    assert_eq!(
        show(&outcome),
        ["low=pc-windows:queued", "pc-only=pc-windows:assigned"]
    );
}
