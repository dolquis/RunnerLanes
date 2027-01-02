use runnerlanes_planner::{
    plan, plan_checks, Check, CheckRoute, Decision, Environment, Host, Inventory, Machine, Policy,
    Reason, Route, Snapshot, Target, Target::*, POLICY_VERSION,
};

// Test the published example itself. Its `main` is not needed here.
#[allow(dead_code)]
#[path = "../examples/one_pr.rs"]
mod one_pr;

const TARGETS: [Target; 4] = [WindowsX64, LinuxX64, MacArm64, LinuxArm64];

// Enumerate each host's choices: stay idle or take one remaining job.
// No reassignment, traversal order or tie-breaking from the planner is needed.
fn maximum_local(hosts: &[Host<'_>], jobs: &[Target]) -> usize {
    let Some((host, rest)) = hosts.split_first() else {
        return 0;
    };
    let mut best = maximum_local(rest, jobs);
    for (i, job) in jobs.iter().enumerate() {
        if host.available.contains(job) {
            let mut remaining = jobs.to_vec();
            remaining.swap_remove(i);
            best = best.max(1 + maximum_local(rest, &remaining));
        }
    }
    best
}

fn check_placement(jobs: &[Target], hosts: &[Host<'_>]) {
    let inventory = Inventory::Trusted(hosts);
    let routes = plan(jobs, inventory);
    let case = || format!("jobs={jobs:?}, hosts={hosts:?}, routes={routes:?}");
    assert_eq!(routes.len(), jobs.len(), "{}", case());
    assert_eq!(routes, plan(jobs, inventory), "unstable result: {}", case());

    let mut used = Vec::new();
    for (job, &route) in jobs.iter().zip(&routes) {
        if let Route::Local(id) = route {
            let compatible = hosts
                .iter()
                .any(|host| host.id == id && host.available.contains(job));
            assert!(compatible, "incompatible route: {}", case());
            assert!(!used.contains(&id), "physical host reused: {}", case());
            used.push(id);
        }
    }
    assert_eq!(used.len(), maximum_local(hosts, jobs), "{}", case());
}

fn host(id: &'static str, available: &'static [Target]) -> Host<'static> {
    Host { id, available }
}

#[test]
fn small_batches_match_exhaustive_placement() {
    // Every ordered batch of up to three jobs, including repeated targets.
    let mut batches = vec![vec![]];
    for a in TARGETS {
        batches.push(vec![a]);
        for b in TARGETS {
            batches.push(vec![a, b]);
            for c in TARGETS {
                batches.push(vec![a, b, c]);
            }
        }
    }

    // Native and guest targets on a single machine share one slot.
    let options: &[&[Target]] = &[
        &[],
        &[WindowsX64],
        &[LinuxX64],
        &[WindowsX64, LinuxX64],
        &[MacArm64],
        &[LinuxArm64],
        &[MacArm64, LinuxArm64],
    ];
    for &first in options {
        for &second in options {
            for &third in options {
                let hosts = [host("a", first), host("b", second), host("c", third)];
                for jobs in &batches {
                    check_placement(jobs, &hosts);
                }
            }
        }
    }
}

#[test]
fn a_scarce_target_can_require_moving_two_earlier_jobs() {
    // Synthetic capabilities connect three targets in a chain.
    let hosts = [
        host("a", &[WindowsX64, LinuxX64]),
        host("b", &[LinuxX64, LinuxArm64]),
        host("c", &[LinuxArm64]),
    ];
    check_placement(&[LinuxX64, LinuxArm64, WindowsX64], &hosts);
}

#[test]
fn even_an_unavailable_host_can_make_the_entire_inventory_ambiguous() {
    let jobs = [WindowsX64, MacArm64];
    for invalid in ["", " \t", "a", " a ", "A", " A "] {
        let hosts = [
            host("a", &[WindowsX64]),
            host("b", &[MacArm64]),
            host(invalid, &[]),
        ];
        assert_eq!(
            plan(&jobs, Inventory::Trusted(&hosts)),
            [Route::Hosted; 2],
            "invalid id: {invalid:?}"
        );
    }
}

// For each check, list the machines it could use. Everything below reads the
// policy and the snapshot directly and never asks the planner what fits.
fn usable_machines(policy: &Policy<'_>, machines: &[Machine<'_>]) -> Vec<Vec<usize>> {
    let mut all = Vec::new();
    for check in policy.checks {
        let mut usable = Vec::new();
        for (index, machine) in machines.iter().enumerate() {
            for id in machine.accepting {
                if check.candidates.contains(id) && suits(policy, check, id) {
                    usable.push(index);
                    break;
                }
            }
        }
        all.push(usable);
    }
    all
}

fn suits(policy: &Policy<'_>, check: &Check<'_>, candidate: &str) -> bool {
    let environment = policy.candidates.iter().find(|e| e.id == candidate);
    let environment = environment.expect("the fixture defines every candidate");
    let missing = check
        .capabilities
        .iter()
        .filter(|name| !environment.capabilities.contains(name));
    environment.target == check.target && missing.count() == 0
}

// Enumerate every assignment: each check stays hosted or takes a free machine.
fn every_local_set(
    usable: &[Vec<usize>],
    used: &mut Vec<usize>,
    local: &mut Vec<bool>,
) -> Vec<Vec<bool>> {
    if local.len() == usable.len() {
        return vec![local.clone()];
    }
    local.push(false);
    let mut sets = every_local_set(usable, used, local);
    local.pop();
    for &machine in &usable[local.len()] {
        if !used.contains(&machine) {
            used.push(machine);
            local.push(true);
            sets.extend(every_local_set(usable, used, local));
            local.pop();
            used.pop();
        }
    }
    sets
}

// Rank a set by its size, then by the checks it keeps from the most important
// priority down. Within one priority, an earlier check counts first.
fn rank(checks: &[Check<'_>], local: &[bool]) -> (usize, Vec<bool>) {
    let mut kept = Vec::new();
    for priority in (0..=3).rev() {
        for (check, &is_local) in checks.iter().zip(local) {
            assert!(check.priority <= 3, "extend the ranking for this fixture");
            if check.priority == priority {
                kept.push(is_local);
            }
        }
    }
    (local.iter().filter(|&&is_local| is_local).count(), kept)
}

// Any machine assignment is fine as long as the best set of checks is local.
fn check_decisions<'a>(policy: Policy<'a>, machines: &[Machine<'_>]) -> Vec<Decision<'a>> {
    let valid = policy.validate().unwrap();
    let snapshot = Snapshot::Trusted(machines);
    let decisions = plan_checks(&valid, snapshot);
    let case = || format!("{:?}, {machines:?}, {decisions:?}", policy.checks);
    assert_eq!(decisions.len(), policy.checks.len(), "{}", case());
    assert_eq!(decisions, plan_checks(&valid, snapshot), "{}", case());

    let mut used = Vec::new();
    for (check, decision) in policy.checks.iter().zip(&decisions) {
        assert_eq!(decision.check, check.id, "{}", case());
        if let CheckRoute::Local(id) = decision.route {
            assert!(check.candidates.contains(&id), "not allowed: {}", case());
            assert!(suits(&policy, check, id), "unsuitable: {}", case());
            let machine = machines.iter().position(|m| m.accepting.contains(&id));
            let machine = machine.unwrap_or_else(|| panic!("not accepting: {}", case()));
            assert!(!used.contains(&machine), "slot reused: {}", case());
            used.push(machine);
        }
    }

    let usable = usable_machines(&policy, machines);
    for ((check, decision), usable) in policy.checks.iter().zip(&decisions).zip(&usable) {
        let expected = match decision.route {
            CheckRoute::Local(_) => Reason::Assigned,
            CheckRoute::Hosted(id) => {
                assert_eq!(id, check.fallback, "{}", case());
                if !check.candidates.iter().any(|id| suits(&policy, check, id)) {
                    Reason::NoCandidate
                } else if usable.is_empty() {
                    Reason::NotAccepting
                } else {
                    let taken = usable.iter().all(|machine| used.contains(machine));
                    assert!(taken, "a usable slot was left free: {}", case());
                    Reason::SlotTaken
                }
            }
        };
        assert_eq!(decision.reason, expected, "{}", case());
    }

    let is_local = |d: &Decision| matches!(d.route, CheckRoute::Local(_));
    let local: Vec<bool> = decisions.iter().map(is_local).collect();
    let best = every_local_set(&usable, &mut vec![], &mut vec![])
        .iter()
        .map(|set| rank(policy.checks, set))
        .max();
    assert_eq!(Some(rank(policy.checks, &local)), best, "{}", case());
    decisions
}

const fn environment(
    id: &'static str,
    target: Target,
    capabilities: &'static [&'static str],
) -> Environment<'static> {
    Environment {
        id,
        target,
        capabilities,
    }
}

// Three machines with two environments each. Capabilities differ between them.
const CANDIDATES: &[Environment] = &[
    environment("a-windows", WindowsX64, &["gpu"]),
    environment("a-linux", LinuxX64, &[]),
    environment("b-windows", WindowsX64, &[]),
    environment("b-linux", LinuxX64, &["docker", "gpu"]),
    environment("c-windows", WindowsX64, &["gpu", "docker"]),
    environment("c-linux", LinuxX64, &["docker"]),
];
const FALLBACKS: &[Environment] = &[
    environment("hosted-windows", WindowsX64, &["docker", "gpu"]),
    environment("hosted-linux", LinuxX64, &["docker", "gpu"]),
];

// Allowed candidates and capabilities vary independently. The last kind allows
// only candidates that cannot run it.
fn check_kinds() -> [Check<'static>; 7] {
    let windows = |capabilities, candidates| Check {
        id: "",
        target: WindowsX64,
        capabilities,
        candidates,
        fallback: "hosted-windows",
        priority: 0,
    };
    let linux = |capabilities, candidates| Check {
        target: LinuxX64,
        fallback: "hosted-linux",
        ..windows(capabilities, candidates)
    };
    [
        windows(&[], &["a-windows", "b-windows", "c-windows"]),
        windows(&["gpu"], &["c-windows", "b-windows", "a-windows"]),
        windows(&[], &["b-windows"]),
        linux(&[], &["a-linux", "b-linux"]),
        linux(&["docker"], &["a-linux", "b-linux", "c-linux"]),
        linux(&["docker", "gpu"], &["c-linux", "b-linux"]),
        linux(&["gpu"], &["a-windows", "c-linux"]),
    ]
}

// Every combination of stopped, native-only, guest-only and fully open machines.
fn every_snapshot() -> Vec<[Machine<'static>; 3]> {
    let machine = |id, accepting| Machine { id, accepting };
    let mut snapshots = Vec::new();
    for a in [
        &[][..],
        &["a-windows"],
        &["a-linux"],
        &["a-windows", "a-linux"],
    ] {
        for b in [
            &[][..],
            &["b-windows"],
            &["b-linux"],
            &["b-linux", "b-windows"],
        ] {
            for c in [
                &[][..],
                &["c-windows"],
                &["c-linux"],
                &["c-windows", "c-linux"],
            ] {
                snapshots.push([machine("a", a), machine("b", b), machine("c", c)]);
            }
        }
    }
    snapshots
}

fn check_every_snapshot(checks: &[Check<'static>]) {
    const IDS: [&str; 4] = ["one", "two", "three", "four"];
    let mut checks = checks.to_vec();
    for (check, id) in checks.iter_mut().zip(IDS) {
        check.id = id;
    }
    let policy = Policy {
        version: POLICY_VERSION,
        candidates: CANDIDATES,
        fallbacks: FALLBACKS,
        checks: &checks,
    };
    for machines in every_snapshot() {
        check_decisions(policy, &machines);
    }
}

#[test]
fn policy_batches_match_exhaustive_placement() {
    // Every ordered batch of up to three checks at two priorities.
    let mut options = Vec::new();
    for kind in check_kinds() {
        for priority in [0, 1] {
            options.push(Check { priority, ..kind });
        }
    }
    check_every_snapshot(&[]);
    for &a in &options {
        check_every_snapshot(&[a]);
        for &b in &options {
            check_every_snapshot(&[a, b]);
            for &c in &options {
                check_every_snapshot(&[a, b, c]);
            }
        }
    }
}

#[test]
fn four_checks_compete_for_three_machines_at_every_priority() {
    let [any_windows, gpu_windows, only_b, any_linux, docker_linux, gpu_linux, _] = check_kinds();
    for batch in [
        [any_windows, any_linux, docker_linux, only_b],
        [gpu_windows, gpu_linux, only_b, any_linux],
    ] {
        for code in 0..256_usize {
            let mut checks = batch;
            for (i, check) in checks.iter_mut().enumerate() {
                check.priority = [0, 1, 2, 3][code >> (2 * i) & 3];
            }
            check_every_snapshot(&checks);
        }
    }
}

#[test]
fn the_example_uses_three_machines_and_one_hosted_fallback() {
    let decisions = check_decisions(one_pr::POLICY, one_pr::MACHINES);
    let summary: Vec<_> = decisions
        .iter()
        .map(|d| (d.check, d.route, d.reason))
        .collect();
    assert_eq!(
        summary,
        [
            ("macos", CheckRoute::Local("mini-macos"), Reason::Assigned),
            (
                "linux-arm",
                CheckRoute::Local("laptop-linux-vm"),
                Reason::Assigned
            ),
            (
                "windows",
                CheckRoute::Local("tower-windows"),
                Reason::Assigned
            ),
            (
                "linux",
                CheckRoute::Hosted("hosted-linux"),
                Reason::SlotTaken
            ),
        ]
    );
}

#[test]
fn stopping_any_example_machine_still_answers_every_check() {
    // Each machine that is still running takes one check.
    let running = one_pr::MACHINES.len() - 1;
    for stopped in 0..one_pr::MACHINES.len() {
        let mut machines = one_pr::MACHINES.to_vec();
        machines[stopped].accepting = &[];
        let decisions = check_decisions(one_pr::POLICY, &machines);
        let assigned = decisions.iter().filter(|d| d.reason == Reason::Assigned);
        assert_eq!(assigned.count(), running, "{decisions:?}");
    }
}
