//! Offline placement for one set of independent jobs.
//!
//! A host's native and guest runners share one capacity unit in this model.
//! The caller supplies *eligible* environments, after all trust and health checks.
//! This library never contacts GitHub, starts a runner, or reserves a machine.

mod checks;
mod policy;

pub use checks::{plan_checks, CheckRoute, Decision, Machine, Reason, Snapshot};
pub use policy::{Check, Environment, Policy, PolicyError, ValidPolicy, POLICY_VERSION};

use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    WindowsX64,
    MacArm64,
    LinuxX64,
    LinuxArm64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Host<'a> {
    pub id: &'a str,
    pub available: &'a [Target],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route<'a> {
    Local(&'a str),
    Hosted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inventory<'a> {
    HostedOnly,
    Trusted(&'a [Host<'a>]),
}

/// Return one route per input job in input order. Hosted means the caller's
/// configured fallback for that job, never a different OS or architecture.
/// Ambiguous host identities disable local routing for the entire batch.
pub fn plan<'a>(jobs: &[Target], inventory: Inventory<'a>) -> Vec<Route<'a>> {
    let mut result = vec![Route::Hosted; jobs.len()];
    let Inventory::Trusted(hosts) = inventory else {
        return result;
    };

    if has_ambiguous_id(hosts.iter().map(|host| host.id)) {
        return result;
    }

    let owners = fill_slots(0..jobs.len(), hosts.len(), &|job, host| {
        hosts[host].available.contains(&jobs[job])
    });
    for (index, owner) in owners.into_iter().enumerate() {
        if let Some(job) = owner {
            result[job] = Route::Local(hosts[index].id);
        }
    }
    result
}

// Blank IDs and IDs that differ only in surrounding space or ASCII case cannot
// prove that two machines are distinct.
fn has_ambiguous_id<'a>(mut ids: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = BTreeSet::new();
    ids.any(|id| {
        let id = id.trim();
        id.is_empty() || !seen.insert(id.to_ascii_lowercase())
    })
}

// Return the job that owns each host. A placed job may move but never loses its
// slot, so the count is maximal and earlier jobs in `order` win any shortage.
fn fill_slots(
    order: impl IntoIterator<Item = usize>,
    hosts: usize,
    compatible: &impl Fn(usize, usize) -> bool,
) -> Vec<Option<usize>> {
    let mut owners = vec![None; hosts];
    for job in order {
        let mut visited = vec![false; hosts];
        place(job, compatible, &mut owners, &mut visited);
    }
    owners
}

// Try to move an earlier job if it occupies the only compatible host.
// A failed search leaves all prior assignments intact.
fn place(
    job: usize,
    compatible: &impl Fn(usize, usize) -> bool,
    owners: &mut [Option<usize>],
    visited: &mut [bool],
) -> bool {
    for i in 0..owners.len() {
        if visited[i] || !compatible(job, i) {
            continue;
        }
        visited[i] = true;
        if let Some(previous) = owners[i] {
            if !place(previous, compatible, owners, visited) {
                continue;
            }
        }
        owners[i] = Some(job);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::Route::*;
    use super::Target::*;
    use super::*;

    fn host(id: &'static str, available: &'static [Target]) -> Host<'static> {
        Host { id, available }
    }

    #[test]
    fn three_jobs_use_three_distinct_machines() {
        let hosts = [
            host("one", &[MacArm64]),
            host("two", &[LinuxArm64]),
            host("three", &[WindowsX64, LinuxX64]),
        ];
        let jobs = [MacArm64, WindowsX64, LinuxArm64];
        let routes = plan(&jobs, Inventory::Trusted(&hosts));
        assert_eq!(routes, [Local("one"), Local("three"), Local("two")]);
    }

    #[test]
    fn flexible_mac_is_kept_for_the_only_compatible_vm() {
        let hosts = [host("a", &[MacArm64, LinuxArm64]), host("b", &[MacArm64])];
        let routes = plan(&[MacArm64, LinuxArm64], Inventory::Trusted(&hosts));
        assert_eq!(routes, [Local("b"), Local("a")]);
    }

    #[test]
    fn windows_and_wsl_share_capacity() {
        let hosts = [host("pc", &[WindowsX64, LinuxX64])];
        let routes = plan(&[WindowsX64, LinuxX64], Inventory::Trusted(&hosts));
        assert_eq!(routes, [Local("pc"), Hosted]);
    }

    #[test]
    fn guests_must_match_the_requested_architecture() {
        let hosts = [host("mac", &[LinuxArm64]), host("busy", &[])];
        let routes = plan(&[LinuxX64, LinuxArm64], Inventory::Trusted(&hosts));
        assert_eq!(routes, [Hosted, Local("mac")]);
    }

    #[test]
    fn no_local_capacity_or_untrusted_input() {
        let jobs = [WindowsX64, MacArm64];
        assert_eq!(plan(&jobs, Inventory::Trusted(&[])), [Hosted, Hosted]);
        assert_eq!(plan(&jobs, Inventory::HostedOnly), [Hosted, Hosted]);
        assert!(plan(&[], Inventory::HostedOnly).is_empty());
    }

    #[test]
    fn ambiguous_physical_host_ids_disable_local_dispatch() {
        let hosts = [host("A", &[MacArm64]), host(" a ", &[LinuxArm64])];
        let jobs = [MacArm64, LinuxArm64];
        assert_eq!(plan(&jobs, Inventory::Trusted(&hosts)), [Hosted, Hosted]);
        let unnamed = [host(" ", &[MacArm64])];
        assert_eq!(plan(&jobs, Inventory::Trusted(&unnamed)), [Hosted, Hosted]);
    }
}
