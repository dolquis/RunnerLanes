use runnerlanes_planner::{plan, Host, Inventory, Route, Target, Target::*};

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
