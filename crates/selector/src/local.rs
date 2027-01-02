//! Placement for local-only mode, where checks may queue on a machine.

use crate::inventory::Sighting;
use crate::setup::Setup;
use crate::{Choice, Failure, Reason};
use runnerlanes_planner::CheckRoute;
use std::cmp::Reverse;

/// Most ways to pick one environment per machine that are examined.
pub const MAX_COMBINATIONS: usize = 4096;

/// The environments each machine could run, by binding position.
type Options = Vec<Vec<usize>>;

/// Refuse a request that no state of the machines could satisfy.
pub(crate) fn feasible(setup: &Setup<'_>, repository: u64) -> Result<(), Failure> {
    let options = options(setup, |binding| {
        setup.bindings[binding].repository == repository
    });
    let mut combinations = 1_usize;
    for group in &options {
        combinations = combinations.saturating_mul(group.len().max(1));
    }
    if combinations > MAX_COMBINATIONS {
        return Err(Failure::TooManyCombinations);
    }
    if covers(setup, &options).next().is_none() {
        return Err(Failure::Unplaceable);
    }
    Ok(())
}

/// Whether the policy allows a local candidate for any check.
pub(crate) fn needed(setup: &Setup<'_>) -> bool {
    setup.policy.checks.iter().any(|c| !c.candidates.is_empty())
}

/// Route every check that has candidates to a local machine.
///
/// Each machine runs one environment, so its native and guest runners never
/// work at the same time within the batch. A busy machine keeps the environment
/// it is running. `None` means that no such placement exists now. Waiting can
/// still produce one, because [`feasible`] accepted the request.
pub(crate) fn place<'p>(setup: &Setup<'p>, sightings: &[Sighting]) -> Option<Vec<Choice<'p>>> {
    let options = options(setup, |binding| {
        sightings[binding].accepting && !blocked(setup, sightings, binding)
    });
    let checks = setup.policy.checks;
    let mut order: Vec<usize> = (0..checks.len()).collect();
    order.sort_by_key(|&check| Reverse(checks[check].priority));

    // Start as many checks as possible, then prefer the higher priorities among
    // them, then the earlier checks of equal priority. The first combination
    // wins a tie.
    let mut best = None;
    for chosen in covers(setup, &options) {
        let idle = |binding: usize| chosen.contains(&binding) && !sightings[binding].busy;
        let plan = setup.plan(idle);
        let placed = |check: usize| matches!(plan[check].route, CheckRoute::Local(_));
        let started = order.iter().copied().filter(|&check| placed(check));
        let score = (
            started.clone().count(),
            started
                .map(|check| checks[check].priority)
                .collect::<Vec<_>>(),
            order.iter().map(|&check| placed(check)).collect::<Vec<_>>(),
        );
        if best.as_ref().is_none_or(|(top, _, _)| score > *top) {
            best = Some((score, chosen, plan));
        }
    }
    let (_, chosen, plan) = best?;

    let mut load: Vec<usize> = chosen
        .iter()
        .map(|&binding| {
            let id = CheckRoute::Local(setup.bindings[binding].candidate);
            let own = plan.iter().filter(|decision| decision.route == id).count();
            own + usize::from(sightings[binding].busy)
        })
        .collect();
    let mut choices: Vec<Choice<'p>> = plan
        .into_iter()
        .map(|decision| Choice {
            check: decision.check,
            route: decision.route,
            reason: Reason::Placement(decision.reason),
        })
        .collect();
    for check in order {
        let choice = &mut choices[check];
        let fixed = checks[check].candidates.is_empty();
        if fixed || matches!(choice.route, CheckRoute::Local(_)) {
            continue;
        }
        let fits = |slot: &usize| setup.suitable[check][chosen[*slot]];
        let slot = (0..chosen.len())
            .filter(fits)
            .min_by_key(|&slot| load[slot])?;
        load[slot] += 1;
        choice.route = CheckRoute::Local(setup.bindings[chosen[slot]].candidate);
        choice.reason = Reason::Queued;
    }
    Some(choices)
}

// Another environment of the same machine is running a job.
fn blocked(setup: &Setup<'_>, sightings: &[Sighting], binding: usize) -> bool {
    let machine = setup.bindings[binding].machine;
    (0..sightings.len()).any(|other| {
        other != binding && sightings[other].busy && setup.bindings[other].machine == machine
    })
}

fn options(setup: &Setup<'_>, usable: impl Fn(usize) -> bool) -> Options {
    let useful = |binding: usize| setup.suitable.iter().any(|row| row[binding]);
    let keep = |&binding: &usize| useful(binding) && usable(binding);
    let machines = setup.machines.iter();
    machines
        .map(|group| group.iter().copied().filter(keep).collect())
        .collect()
}

/// Every way to pick one environment per machine that serves all local checks.
/// Machines and environments keep the order of the configuration, and the last
/// machine varies first.
fn covers<'s>(setup: &'s Setup<'_>, options: &'s Options) -> impl Iterator<Item = Vec<usize>> + 's {
    let groups: Vec<&Vec<usize>> = options.iter().filter(|group| !group.is_empty()).collect();
    let combinations = groups.iter().map(|group| group.len()).product::<usize>();
    (0..combinations)
        .map(move |mut number| {
            let mut chosen = vec![0; groups.len()];
            for (slot, group) in groups.iter().enumerate().rev() {
                chosen[slot] = group[number % group.len()];
                number /= group.len();
            }
            chosen
        })
        .filter(|chosen| {
            setup.policy.checks.iter().enumerate().all(|(check, c)| {
                c.candidates.is_empty() || chosen.iter().any(|&b| setup.suitable[check][b])
            })
        })
}
