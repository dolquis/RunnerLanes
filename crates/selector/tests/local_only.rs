//! Local-only mode: queueing, waiting and visible failure.

mod common;

use common::*;
use runnerlanes_guard::trust::Request;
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
    let outcome = listed(&setup, LOCAL_ONLY, &[page(&[pc_windows(), box_windows()])]);
    assert_eq!(
        show(&outcome),
        [
            "windows=box-windows:assigned",
            "second=pc-windows:assigned",
            "pc-only=pc-windows:queued",
            "fixed=hosted-linux:no_candidate",
        ]
    );
    let outcome = listed(
        &setup,
        LOCAL_ONLY,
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
    let outcome = listed(&setup, LOCAL_ONLY, &[listing]);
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
    let outcome = listed(&setup, LOCAL_ONLY, &[page(&all)]);
    assert!(show(&outcome).iter().all(|s| s.ends_with(":assigned")));
}

#[test]
fn a_busy_runner_is_chosen_and_reported_as_queued() {
    let setup = setup(&[LINUX]);
    let outcome = listed(&setup, LOCAL_ONLY, &[page(&[busy(pc_linux())])]);
    assert_eq!(show(&outcome), ["linux=pc-linux:queued"]);
    assert_eq!(outcome.did, [Did::Fetched(1)]);
}

#[test]
fn checks_without_candidates_stay_hosted_without_a_listing() {
    let outcome = run(&setup(&[FIXED]), LOCAL_ONLY, &[]);
    assert_eq!(show(&outcome), ["fixed=hosted-linux:no_candidate"]);
}

#[test]
fn two_environments_of_one_machine_are_never_mixed() {
    // No state of the machine can serve both, so there is nothing to wait for.
    let outcome = run(&setup(&[PC_ONLY, LINUX]), LOCAL_ONLY, &[]);
    assert_eq!(outcome.result, Err(Failure::Unplaceable));

    // The guest is needed, so Windows moves to the other machine.
    let all = page(&[pc_windows(), pc_linux(), box_windows()]);
    let outcome = listed(&setup(&[WINDOWS, SECOND, LINUX]), LOCAL_ONLY, &[all]);
    assert_eq!(
        show(&outcome),
        [
            "windows=box-windows:assigned",
            "second=box-windows:queued",
            "linux=pc-linux:assigned",
        ]
    );

    let other = |request| Request {
        repository: Some(8),
        head_repository: Some(8),
        ..request
    };
    let outcome = run(&setup(&[LINUX]), other(LOCAL_ONLY), &[]);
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
        let outcome = listed(&setup, LOCAL_ONLY, &[state, state, ready]);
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

        let outcome = listed(&setup, LOCAL_ONLY, &[state]);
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
            let outcome = run(&setup, LOCAL_ONLY, &script);
            assert!(outcome.elapsed <= wait);
            assert!(outcome.result.is_err());
        }
    }
}

#[test]
fn a_failed_repeat_is_an_error_even_after_a_complete_listing() {
    let script = [page(&[]), Reply::Disconnected];
    let outcome = listed(&setup(&[LINUX]), LOCAL_ONLY, &script);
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
    let outcome = listed(&wide(12), LOCAL_ONLY, &[page(&ready)]);
    assert!(show(&outcome).iter().all(|s| s.ends_with(":assigned")));
    let outcome = run(&wide(13), LOCAL_ONLY, &[]);
    assert_eq!(outcome.result, Err(Failure::TooManyCombinations));
    let outcome = listed(&wide(13), AUTO, &[Reply::Disconnected]);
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
                let outcome = listed(&setup, LOCAL_ONLY, &[page(&seen)]);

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
    let outcome = listed(&setup, LOCAL_ONLY, &[page(&[pc_windows()])]);
    assert_eq!(
        show(&outcome),
        ["low=pc-windows:queued", "pc-only=pc-windows:assigned"]
    );
}

#[test]
fn a_request_without_enough_time_is_not_started() {
    let (setup, trusted) = (setup(&[LINUX]), trusted());
    let first = |now| {
        let Progress::Fetch(fetch) = start(&setup, &trusted, &LOCAL_ONLY, now) else {
            panic!("expected a request");
        };
        fetch.reply(now, page(&[]))
    };
    let unavailable =
        |p| matches!(p, Progress::Done(Err(failure)) if failure == Failure::LocalUnavailable);
    // After the wait, 500 ms or 499 ms would remain.
    assert!(matches!(first(ms(34_500)), Progress::Wait(_)));
    assert!(unavailable(first(ms(34_501))));
    for now in [39_501, 39_900, 50_000] {
        let Progress::Wait(wait) = first(ms(30_000)) else {
            panic!("expected a wait");
        };
        assert!(unavailable(wait.resume(ms(now))), "{now}");
    }
}

#[test]
fn a_check_that_fits_no_candidate_is_unplaceable() {
    let wrong_system = Check {
        candidates: &["pc-windows"],
        ..LINUX
    };
    let wrong_tools = Check {
        capabilities: &["gpu"],
        fallback: "hosted-gpu",
        ..LINUX
    };
    let gpu = Environment {
        capabilities: &["gpu"],
        ..env("hosted-gpu", LinuxX64)
    };
    for check in [wrong_system, wrong_tools] {
        let policy = Policy {
            fallbacks: Vec::leak(vec![env("hosted-linux", LinuxX64), gpu]),
            ..policy(Vec::leak(vec![check]))
        };
        let setup = Setup::new(policy, BINDINGS, DEFAULT_LOCAL_WAIT).unwrap();
        let outcome = run(&setup, LOCAL_ONLY, &[]);
        assert_eq!(outcome.result, Err(Failure::Unplaceable));
    }
}

// Two machines with two environments each, and two machines with one. Each
// entry is the candidate, its machine and whether it runs Windows.
const FLEET: [(&str, usize, bool); 6] = [
    ("m-win", 0, true),
    ("m-linux", 0, false),
    ("n-win", 1, true),
    ("n-linux", 1, false),
    ("r-win", 2, true),
    ("s-linux", 3, false),
];

fn fleet(checks: Vec<Check<'static>>) -> Setup<'static> {
    let target = |windows| if windows { WindowsX64 } else { LinuxX64 };
    let candidates = FLEET.map(|(id, _, windows)| env(id, target(windows)));
    let machines = ["m", "n", "r", "s"];
    let bindings = FLEET.map(|(id, machine, _)| bind(id, machines[machine], id));
    let policy = Policy {
        candidates: Vec::leak(candidates.into()),
        ..policy(Vec::leak(checks))
    };
    Setup::new(policy, Vec::leak(bindings.into()), DEFAULT_LOCAL_WAIT).unwrap()
}

/// `states` holds 0 for idle, 1 for busy, 2 for closed and 3 for missing.
fn fleet_page(states: [usize; 6]) -> Reply<'static> {
    let seen = FLEET.iter().zip(states).enumerate();
    let runners: Vec<_> = seen
        .filter_map(|(id, (&(name, _, windows), state))| {
            let os = if windows { "Windows" } else { "Linux" };
            observed(runner(id as u64, os, "X64", name), state)
        })
        .collect();
    page(&runners)
}

fn fleet_check(
    id: &'static str,
    candidates: &'static [&'static str],
    priority: u8,
) -> Check<'static> {
    let kind = if candidates[0].ends_with("win") {
        WINDOWS
    } else {
        LINUX
    };
    Check {
        id,
        candidates,
        priority,
        ..kind
    }
}

#[test]
fn priority_outranks_input_order_across_combinations() {
    let setup = fleet(vec![
        fleet_check("a", &["m-win", "r-win"], 9),
        fleet_check("b", &["m-linux", "s-linux"], 9),
        fleet_check("c", &["n-win", "r-win"], 9),
        fleet_check("w", &["m-linux", "n-linux"], 0),
    ]);
    let listing = fleet_page([0, 0, 0, 0, 1, 1]);
    assert_eq!(
        show(&listed(&setup, LOCAL_ONLY, &[listing])),
        [
            "a=r-win:queued",
            "b=m-linux:assigned",
            "c=n-win:assigned",
            "w=m-linux:queued"
        ]
    );
}

// Whether the checks in `mask` can start together on distinct idle runners.
fn can_start(checks: &[Check], mask: usize, idle: &[usize]) -> bool {
    let Some(check) = (0..checks.len()).find(|c| mask >> c & 1 == 1) else {
        return true;
    };
    idle.iter().enumerate().any(|(at, &slot)| {
        let mut rest = idle.to_vec();
        rest.remove(at);
        checks[check].candidates.contains(&FLEET[slot].0)
            && can_start(checks, mask & !(1 << check), &rest)
    })
}

/// Checks by falling priority. Equal priorities keep the input order.
fn by_priority(checks: &[Check]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..checks.len()).collect();
    order.sort_by(|&a, &b| checks[b].priority.cmp(&checks[a].priority).then(a.cmp(&b)));
    order
}

/// Try every choice of environments and every set of checks. Return the runners
/// of the best choice and the checks that start, by position.
fn best_choice(checks: &[Check], states: [usize; 6]) -> Option<(Vec<usize>, Vec<bool>)> {
    let accepts = |check: &Check, slot: usize| check.candidates.contains(&FLEET[slot].0);
    let usable = |slot: usize| {
        let sibling = |other: usize| other != slot && FLEET[other].1 == FLEET[slot].1;
        states[slot] <= 1
            && !(0..6).any(|other| sibling(other) && states[other] == 1)
            && checks.iter().any(|check| accepts(check, slot))
    };
    let mut choices = vec![vec![]];
    for machine in 0..4 {
        let on = |&slot: &usize| FLEET[slot].1 == machine && usable(slot);
        let slots: Vec<usize> = (0..6).filter(on).collect();
        if !slots.is_empty() {
            let extend = |choice: &Vec<usize>| {
                let choice = choice.clone();
                slots
                    .clone()
                    .into_iter()
                    .map(move |s| [&choice[..], &[s]].concat())
            };
            choices = choices.iter().flat_map(extend).collect::<Vec<_>>();
        }
    }

    let order = by_priority(checks);
    let mut top: (usize, Vec<u8>, Vec<bool>) = Default::default();
    let mut best = None;
    for choice in choices {
        let served = |check: &Check| choice.iter().any(|&slot| accepts(check, slot));
        if !checks.iter().all(served) {
            continue;
        }
        let idle: Vec<usize> = choice.iter().copied().filter(|&s| states[s] == 0).collect();
        for mask in 0..1_usize << checks.len() {
            if !can_start(checks, mask, &idle) {
                continue;
            }
            let starts: Vec<bool> = (0..checks.len()).map(|c| mask >> c & 1 == 1).collect();
            let ranked: Vec<usize> = order.iter().copied().filter(|&c| starts[c]).collect();
            let key = (
                ranked.len(),
                ranked.iter().map(|&c| checks[c].priority).collect(),
                order.iter().map(|&c| starts[c]).collect(),
            );
            if best.is_none() || key > top {
                top = key;
                best = Some((choice.clone(), starts));
            }
        }
    }
    best
}

#[test]
fn combinations_match_an_independent_search() {
    const KINDS: [&[&str]; 5] = [
        &["m-win", "r-win"],
        &["m-linux", "s-linux"],
        &["n-win", "r-win"],
        &["m-linux", "n-linux"],
        &["m-win", "n-win"],
    ];
    const IDS: [&str; 4] = ["a", "b", "c", "d"];
    let (mut placed, mut failed) = (0, 0);
    for size in 1..=4_u32 {
        for number in 0..10_usize.pow(size) {
            let make = |at: u32| {
                let digit = number / 10_usize.pow(at) % 10;
                let priority = (digit / 5 * 9) as u8;
                fleet_check(IDS[at as usize], KINDS[digit % 5], priority)
            };
            let checks: Vec<Check> = (0..size).map(make).collect();
            let setup = fleet(checks.clone());
            // Four checks use one state, so that the test stays quick.
            let states = [[0, 0, 0, 0, 1, 1], [1, 0, 0, 0, 1, 0], [0, 2, 0, 0, 0, 1]];
            let more = [[0, 0, 0, 1, 0, 0], [3, 0, 0, 0, 1, 1], [0, 1, 2, 0, 0, 1]];
            let all = [states, more].concat();
            for &states in &all[..if size == 4 { 1 } else { all.len() }] {
                let outcome = listed(&setup, LOCAL_ONLY, &[fleet_page(states)]);
                let case = || format!("{} {states:?} {outcome:?}", number);
                let Some((choice, starts)) = best_choice(&checks, states) else {
                    assert!(outcome.result.is_err(), "{}", case());
                    failed += 1;
                    continue;
                };
                let choices = outcome.result.as_ref().unwrap();
                let slot = |check: usize| match choices[check].route {
                    CheckRoute::Local(id) => FLEET.iter().position(|f| f.0 == id).unwrap(),
                    CheckRoute::Hosted(_) => panic!("{}", case()),
                };
                let mut load = [0; 6];
                for &chosen in &choice {
                    load[chosen] = states[chosen];
                }
                for check in (0..checks.len()).filter(|&c| starts[c]) {
                    assert_eq!(choices[check].reason.to_string(), "assigned", "{}", case());
                    assert!(choice.contains(&slot(check)), "{}", case());
                    assert!(checks[check].candidates.contains(&FLEET[slot(check)].0));
                    load[slot(check)] += 1;
                    assert_eq!(load[slot(check)], 1, "{}", case());
                }
                for check in by_priority(&checks) {
                    if starts[check] {
                        continue;
                    }
                    let fits = |s: &&usize| checks[check].candidates.contains(&FLEET[**s].0);
                    let expected = *choice
                        .iter()
                        .filter(fits)
                        .min_by_key(|s| load[**s])
                        .unwrap();
                    assert_eq!(slot(check), expected, "{}", case());
                    assert_eq!(choices[check].reason, Reason::Queued, "{}", case());
                    load[expected] += 1;
                }
                placed += 1;
            }
        }
    }
    assert!(placed > 1000 && failed > 100, "{placed} {failed}");
}
