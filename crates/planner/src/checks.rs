//! Placement of policy checks on one snapshot of physical machines.

use crate::policy::{Check, ValidPolicy};
use crate::{fill_slots, has_ambiguous_id};
use std::cmp::Reverse;

/// One physical machine. Its native and guest candidates share one slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Machine<'a> {
    pub id: &'a str,
    /// IDs of the policy candidates this machine can start now. Leave it empty
    /// for a stopped or busy machine. IDs the policy does not define are ignored.
    pub accepting: &'a [&'a str],
}

/// Live availability, kept apart from the policy. `Trusted` is the caller's
/// statement about its own evidence, never proof of trust.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snapshot<'a> {
    HostedOnly,
    Trusted(&'a [Machine<'a>]),
}

/// Both variants carry an ID from the policy, never one from the snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckRoute<'a> {
    Local(&'a str),
    Hosted(&'a str),
}

/// Why a check got its route. The first applicable reason is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The snapshot disabled local placement.
    HostedOnly,
    /// A machine ID is blank or repeated, or two machines offer one candidate.
    AmbiguousInventory,
    /// The check has a local slot.
    Assigned,
    /// No allowed candidate has the required target and capabilities.
    NoCandidate,
    /// Suitable candidates exist, but no machine is accepting one.
    NotAccepting,
    /// Every machine accepting a suitable candidate is used by another check.
    SlotTaken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision<'a> {
    pub check: &'a str,
    pub route: CheckRoute<'a>,
    pub reason: Reason,
}

/// Return one decision per check in policy order.
///
/// The number of local checks is always the maximum for the snapshot. Within
/// that maximum, higher priorities are placed first and ties follow policy
/// order. Priority does not choose which machine a check gets.
pub fn plan_checks<'a>(policy: &ValidPolicy<'a>, snapshot: Snapshot<'_>) -> Vec<Decision<'a>> {
    let policy = policy.definition();
    let checks = policy.checks;
    let all_hosted = |reason| checks.iter().map(|check| hosted(check, reason)).collect();

    let Snapshot::Trusted(machines) = snapshot else {
        return all_hosted(Reason::HostedOnly);
    };
    let offered_twice = policy.candidates.iter().any(|candidate| {
        let offers = |machine: &&Machine<'_>| machine.accepting.contains(&candidate.id);
        machines.iter().filter(offers).count() > 1
    });
    if offered_twice || has_ambiguous_id(machines.iter().map(|machine| machine.id)) {
        return all_hosted(Reason::AmbiguousInventory);
    }

    let suitable: Vec<Vec<&'a str>> = checks
        .iter()
        .map(|check| {
            let runs = |id: &&str| {
                let mut defined = policy.candidates.iter();
                defined.any(|candidate| candidate.id == *id && check.runs_on(candidate))
            };
            check.candidates.iter().copied().filter(runs).collect()
        })
        .collect();
    let offer = |check: usize, machine: usize| {
        let accepting = machines[machine].accepting;
        let mut ids = suitable[check].iter().copied();
        ids.find(|id| accepting.contains(id))
    };

    // The sort is stable, so equal priorities keep policy order.
    let mut order: Vec<usize> = (0..checks.len()).collect();
    order.sort_by_key(|&check| Reverse(checks[check].priority));
    let owners = fill_slots(order, machines.len(), &|check, machine| {
        offer(check, machine).is_some()
    });

    let mut local = vec![None; checks.len()];
    for (machine, owner) in owners.into_iter().enumerate() {
        if let Some(check) = owner {
            local[check] = offer(check, machine);
        }
    }
    checks
        .iter()
        .enumerate()
        .map(|(index, check)| {
            if let Some(candidate) = local[index] {
                return Decision {
                    check: check.id,
                    route: CheckRoute::Local(candidate),
                    reason: Reason::Assigned,
                };
            }
            let reason = if suitable[index].is_empty() {
                Reason::NoCandidate
            } else if (0..machines.len()).all(|machine| offer(index, machine).is_none()) {
                Reason::NotAccepting
            } else {
                Reason::SlotTaken
            };
            hosted(check, reason)
        })
        .collect()
}

fn hosted<'a>(check: &Check<'a>, reason: Reason) -> Decision<'a> {
    Decision {
        check: check.id,
        route: CheckRoute::Hosted(check.fallback),
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::CheckRoute::*;
    use super::Reason::*;
    use super::*;
    use crate::Target::*;
    use crate::{Environment, Policy, POLICY_VERSION};

    const fn env(
        id: &'static str,
        target: crate::Target,
        capabilities: &'static [&'static str],
    ) -> Environment<'static> {
        Environment {
            id,
            target,
            capabilities,
        }
    }

    const CANDIDATES: &[Environment] = &[
        env("pc-windows", WindowsX64, &["gpu"]),
        env("pc-linux", LinuxX64, &[]),
        env("box-windows", WindowsX64, &[]),
        env("box-linux", LinuxX64, &[]),
    ];
    const FALLBACKS: &[Environment] = &[
        env("hosted-windows", WindowsX64, &["gpu"]),
        env("hosted-linux", LinuxX64, &[]),
    ];
    const PC: Machine = machine("pc", &["pc-windows", "pc-linux"]);
    const BOX: Machine = machine("box", &["box-windows", "box-linux"]);
    const WINDOWS: Check = Check {
        id: "windows",
        target: WindowsX64,
        capabilities: &[],
        candidates: &["pc-windows", "box-windows"],
        fallback: "hosted-windows",
        priority: 0,
    };
    const LINUX: Check = Check {
        id: "linux",
        target: LinuxX64,
        capabilities: &[],
        candidates: &["pc-linux", "box-linux"],
        fallback: "hosted-linux",
        priority: 0,
    };

    const fn machine(id: &'static str, accepting: &'static [&'static str]) -> Machine<'static> {
        Machine { id, accepting }
    }

    fn run(checks: &[Check<'static>], snapshot: Snapshot) -> Vec<(CheckRoute<'static>, Reason)> {
        // Leaking a few synthetic checks keeps the results simple to compare.
        let checks: &'static [Check] = Vec::leak(checks.to_vec());
        let policy = Policy {
            version: POLICY_VERSION,
            candidates: CANDIDATES,
            fallbacks: FALLBACKS,
            checks,
        };
        let policy = policy.validate().unwrap();
        let decisions = plan_checks(&policy, snapshot);
        assert_eq!(decisions, plan_checks(&policy, snapshot));
        assert!(decisions
            .iter()
            .map(|d| d.check)
            .eq(checks.iter().map(|c| c.id)));
        decisions.iter().map(|d| (d.route, d.reason)).collect()
    }

    #[test]
    fn hosted_reasons_tell_missing_closed_and_taken_slots_apart() {
        let gpu = Check {
            id: "gpu",
            capabilities: &["gpu"],
            candidates: &["box-windows"],
            ..WINDOWS
        };
        let closed = Check {
            id: "closed",
            candidates: &["box-windows"],
            ..WINDOWS
        };
        let stopped = machine("box", &[]);
        assert_eq!(
            run(
                &[gpu, closed, WINDOWS, LINUX],
                Snapshot::Trusted(&[PC, stopped])
            ),
            [
                (Hosted("hosted-windows"), NoCandidate),
                (Hosted("hosted-windows"), NotAccepting),
                (Local("pc-windows"), Assigned),
                (Hosted("hosted-linux"), SlotTaken),
            ]
        );
    }

    #[test]
    fn only_allowed_candidates_with_every_capability_are_used() {
        let gpu = Check {
            capabilities: &["gpu"],
            ..WINDOWS
        };
        let wrong_os = Check {
            id: "wrong-os",
            candidates: &["box-windows"],
            ..LINUX
        };
        let none_allowed = Check {
            id: "none-allowed",
            candidates: &[],
            ..LINUX
        };
        assert_eq!(
            run(
                &[gpu, wrong_os, none_allowed],
                Snapshot::Trusted(&[BOX, PC])
            ),
            [
                (Local("pc-windows"), Assigned),
                (Hosted("hosted-linux"), NoCandidate),
                (Hosted("hosted-linux"), NoCandidate),
            ]
        );
    }

    #[test]
    fn empty_batches_and_stopped_machines_keep_the_result_count() {
        let both = Snapshot::Trusted(&[PC, BOX]);
        assert_eq!(run(&[], both), []);
        let expected = [
            (Hosted("hosted-windows"), NotAccepting),
            (Hosted("hosted-linux"), NotAccepting),
        ];
        let stopped = [machine("pc", &[]), machine("box", &[])];
        assert_eq!(
            run(&[WINDOWS, LINUX], Snapshot::Trusted(&stopped)),
            expected
        );
        assert_eq!(run(&[WINDOWS, LINUX], Snapshot::Trusted(&[])), expected);
    }

    #[test]
    fn hosted_only_does_not_look_at_candidates() {
        let none_allowed = Check {
            candidates: &[],
            ..WINDOWS
        };
        assert_eq!(
            run(&[none_allowed, LINUX], Snapshot::HostedOnly),
            [
                (Hosted("hosted-windows"), HostedOnly),
                (Hosted("hosted-linux"), HostedOnly),
            ]
        );
    }

    #[test]
    fn a_dedicated_check_moves_a_flexible_one() {
        let dedicated = Check {
            id: "dedicated",
            candidates: &["pc-linux"],
            ..LINUX
        };
        // Moving the more important check to another machine is allowed.
        let important = Check {
            priority: 9,
            ..WINDOWS
        };
        assert_eq!(
            run(&[important, dedicated], Snapshot::Trusted(&[PC, BOX])),
            [
                (Local("box-windows"), Assigned),
                (Local("pc-linux"), Assigned)
            ]
        );
    }

    #[test]
    fn priority_decides_who_gets_a_scarce_slot_and_ties_follow_input_order() {
        let urgent = Check {
            priority: 1,
            ..LINUX
        };
        let one = Snapshot::Trusted(&[PC]);
        assert_eq!(
            run(&[WINDOWS, urgent], one),
            [
                (Hosted("hosted-windows"), SlotTaken),
                (Local("pc-linux"), Assigned),
            ]
        );
        assert_eq!(
            run(&[WINDOWS, LINUX], one),
            [
                (Local("pc-windows"), Assigned),
                (Hosted("hosted-linux"), SlotTaken),
            ]
        );
    }

    #[test]
    fn machines_are_tried_in_snapshot_order_then_candidates_in_check_order() {
        let first = |machines: &[Machine]| run(&[LINUX], Snapshot::Trusted(machines))[0].0;
        assert_eq!(first(&[PC, BOX]), Local("pc-linux"));
        assert_eq!(first(&[BOX, PC]), Local("box-linux"));

        let reversed = Check {
            candidates: &["box-linux", "pc-linux"],
            ..LINUX
        };
        let shared = [machine("pc", &["pc-linux", "box-linux"])];
        let routes = run(&[reversed], Snapshot::Trusted(&shared));
        assert_eq!(routes, [(Local("box-linux"), Assigned)]);
    }

    #[test]
    fn conflicting_identities_send_the_whole_batch_to_hosted() {
        let expected = [
            (Hosted("hosted-windows"), AmbiguousInventory),
            (Hosted("hosted-linux"), AmbiguousInventory),
        ];
        let cases = [
            [PC, machine(" PC ", &[])],
            [PC, machine(" ", &[])],
            // One candidate is one environment on one machine.
            [PC, machine("box", &["pc-linux"])],
        ];
        for machines in &cases {
            let routes = run(&[WINDOWS, LINUX], Snapshot::Trusted(machines));
            assert_eq!(routes, expected, "{machines:?}");
        }
        // The conflict counts even if no check in the batch allows the candidate.
        let routes = run(&[WINDOWS], Snapshot::Trusted(&cases[2]));
        assert_eq!(routes, expected[..1]);
    }

    #[test]
    fn repeats_on_one_machine_and_unknown_candidates_are_harmless() {
        let machines = [
            machine("pc", &["pc-linux", "other", "pc-linux"]),
            machine("box", &["other", "Box-Linux"]),
        ];
        let second = Check {
            id: "second",
            ..LINUX
        };
        assert_eq!(
            run(&[LINUX, second], Snapshot::Trusted(&machines)),
            [
                (Local("pc-linux"), Assigned),
                (Hosted("hosted-linux"), SlotTaken),
            ]
        );
    }
}
