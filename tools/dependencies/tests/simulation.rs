//! Offline rehearsal for a future selector and local agent. Only the planner
//! is product code. All runner identities and observations are synthetic.

use runnerlanes_planner::{plan, Host, Inventory, Route, Route::*, Target, Target::*};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::{Barrier, Mutex};
use std::thread;

#[derive(Deserialize)]
struct Page {
    total_count: usize,
    runners: Vec<Runner>,
}

#[derive(Deserialize)]
struct Runner {
    id: u64,
    status: String,
    busy: bool,
}

// The mock transport supplies freshness and elapsed ticks outside the JSON.
#[derive(Clone, Copy, Debug)]
struct Response {
    body: &'static str,
    stale: bool,
    ticks: u8,
}

#[derive(Clone, Copy, Debug)]
enum Failure {
    Http503,
    Disconnected,
}

type Reply = Result<Response, Failure>;

const FIRST: Response = Response {
    body: r#"{"total_count":4,"runners":[
        {"id":1,"status":"online","busy":false},
        {"id":2,"status":"online","busy":false}]}"#,
    stale: false,
    ticks: 1,
};
const SECOND: Response = Response {
    body: r#"{"total_count":4,"runners":[
        {"id":3,"status":"online","busy":false},
        {"id":4,"status":"online","busy":false}]}"#,
    ..FIRST
};

// Script one GitHub runner-list response per page. Discard partial snapshots.
fn list_runners(pages: &[Reply]) -> Option<BTreeMap<u64, Runner>> {
    let mut budget = 2_u8;
    let mut total = None;
    let mut runners = BTreeMap::new();
    for reply in pages {
        let response = reply.as_ref().ok()?;
        budget = budget.checked_sub(response.ticks)?;
        let page: Page = serde_json::from_str(response.body).ok()?;
        if response.stale || *total.get_or_insert(page.total_count) != page.total_count {
            return None;
        }
        for runner in page.runners {
            if runners.insert(runner.id, runner).is_some() {
                return None;
            }
        }
        if runners.len() == page.total_count {
            return Some(runners);
        }
    }
    None
}

// The trusted fixture binds two runner IDs to each physical host. A busy
// sibling consumes the entire slot even if the other runner reports idle.
fn available(runners: &BTreeMap<u64, Runner>, bindings: [(u64, Target); 2]) -> Vec<Target> {
    let mut targets = Vec::new();
    for (id, target) in bindings {
        if let Some(runner) = runners.get(&id) {
            if runner.busy {
                return vec![];
            }
            if runner.status == "online" {
                targets.push(target);
            }
        }
    }
    targets
}

fn check_routes(pages: &[Reply], expected: [Route; 4]) {
    let jobs = [WindowsX64, LinuxX64, MacArm64, LinuxArm64];
    let Some(runners) = list_runners(pages) else {
        assert_eq!(plan(&jobs, Inventory::HostedOnly), expected, "{pages:?}");
        return;
    };
    let hosts = [
        Host {
            id: "a",
            available: &available(&runners, [(1, WindowsX64), (2, LinuxX64)]),
        },
        Host {
            id: "b",
            available: &available(&runners, [(3, MacArm64), (4, LinuxArm64)]),
        },
    ];
    assert_eq!(
        plan(&jobs, Inventory::Trusted(&hosts)),
        expected,
        "{pages:?}"
    );
}

#[test]
fn paged_inventory_shares_slots_and_preserves_job_order() {
    check_routes(
        &[Ok(FIRST), Ok(SECOND)],
        [Local("a"), Hosted, Local("b"), Hosted],
    );
}

#[test]
fn partial_and_complete_outages_remove_only_unavailable_capacity() {
    let guests = Response {
        body: r#"{"total_count":4,"runners":[
            {"id":1,"status":"offline","busy":false},
            {"id":2,"status":"online","busy":false},
            {"id":3,"status":"offline","busy":false},
            {"id":4,"status":"online","busy":false}]}"#,
        ..FIRST
    };
    check_routes(&[Ok(guests)], [Hosted, Local("a"), Hosted, Local("b")]);
    let offline = Response {
        body: r#"{"total_count":4,"runners":[
            {"id":1,"status":"offline","busy":false},
            {"id":2,"status":"offline","busy":false}]}"#,
        ..FIRST
    };
    let busy = Response {
        body: r#"{"total_count":4,"runners":[
            {"id":3,"status":"online","busy":false},
            {"id":4,"status":"online","busy":true}]}"#,
        ..SECOND
    };
    check_routes(
        &[Ok(offline), Ok(SECOND)],
        [Hosted, Hosted, Local("b"), Hosted],
    );
    check_routes(&[Ok(FIRST), Ok(busy)], [Local("a"), Hosted, Hosted, Hosted]);
    check_routes(&[Ok(offline), Ok(busy)], [Hosted; 4]);
}

#[test]
fn a_failed_or_inconsistent_second_page_discards_the_first() {
    check_routes(&[Ok(FIRST)], [Hosted; 4]);
    for second in [
        Err(Failure::Http503),
        Err(Failure::Disconnected),
        Ok(Response {
            stale: true,
            ..SECOND
        }),
        Ok(Response { ticks: 2, ..SECOND }), // exceeds the cumulative deadline
        Ok(Response {
            body: "{",
            ..SECOND
        }),
        Ok(Response {
            body: r#"{"total_count":2,"runners":[]}"#,
            ..SECOND
        }),
        Ok(FIRST), // repeated IDs
    ] {
        check_routes(&[Ok(FIRST), second], [Hosted; 4]);
    }
}

// Model one physical agent and the explicit rerun protocol. A route alone
// cannot reserve the host or move a queued job to a hosted runner.
#[derive(Debug, PartialEq)]
enum Attempt {
    LocalQueued,
    Cancelling,
    Stopped,
    HostedQueued,
}

enum Event<'a> {
    Admit(Route<'a>),
    Cancel,
    ConfirmStop,
    RequestHosted,
}
use Event::*;

#[derive(Default)]
struct Agent {
    asleep: bool,
    jobs: BTreeMap<usize, Attempt>,
}

impl Agent {
    fn apply(&mut self, job: usize, event: Event) -> bool {
        use Attempt::*;
        let occupied = self
            .jobs
            .values()
            .any(|s| matches!(s, LocalQueued | Cancelling));
        let next = match (self.jobs.get(&job), event) {
            (None, Admit(Local("a"))) if !self.asleep && !occupied => LocalQueued,
            (Some(LocalQueued), Cancel) => Cancelling,
            (Some(Cancelling), ConfirmStop) => Stopped,
            (Some(Stopped), RequestHosted) => HostedQueued,
            _ => return false,
        };
        self.jobs.insert(job, next);
        true
    }
}

fn select(target: Target) -> Route<'static> {
    const HOSTS: &[Host] = &[Host {
        id: "a",
        available: &[WindowsX64, LinuxX64],
    }];
    plan(&[target], Inventory::Trusted(HOSTS))[0]
}

#[test]
fn sleep_after_selection_blocks_local_admission() {
    let mut agent = Agent::default();
    let route = select(WindowsX64);
    assert_eq!(route, Local("a"));
    agent.asleep = true;
    assert!(!agent.apply(1, Admit(route)));
    assert!(agent.jobs.is_empty());
}

#[test]
fn concurrent_native_and_guest_batches_admit_exactly_one_job() {
    let routes = [WindowsX64, LinuxX64].map(select);
    assert_eq!(routes, [Local("a"); 2]);
    let agent = Mutex::new(Agent::default());
    let ready = Barrier::new(2);
    let admit = |job: usize| {
        ready.wait();
        agent.lock().unwrap().apply(job, Admit(routes[job]))
    };
    let results = thread::scope(|scope| {
        let native = scope.spawn(|| admit(0));
        let guest = admit(1);
        [native.join().unwrap(), guest]
    });
    assert_ne!(results[0], results[1]);
    let winner = results.iter().position(|&ok| ok).unwrap();
    assert_eq!(
        agent.into_inner().unwrap().jobs,
        BTreeMap::from([(winner, Attempt::LocalQueued)])
    );
}

#[test]
fn hosted_rerun_requires_confirmed_stop_and_is_accepted_once() {
    let mut agent = Agent::default();
    let native = select(WindowsX64);
    let guest = select(LinuxX64);
    assert!(agent.apply(1, Admit(native)));
    assert!(!agent.apply(1, RequestHosted));
    assert!(agent.apply(1, Cancel));
    assert!(!agent.apply(1, RequestHosted));
    assert!(!agent.apply(2, Admit(guest)));
    assert!(agent.apply(1, ConfirmStop));
    assert_eq!(agent.jobs[&1], Attempt::Stopped);
    assert!(agent.apply(2, Admit(guest)));
    assert!(agent.apply(1, RequestHosted));
    assert!(!agent.apply(1, RequestHosted));
    assert_eq!(agent.jobs[&1], Attempt::HostedQueued);
}
