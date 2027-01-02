//! A synthetic GitHub, machine, disk and clock for one slot.
//!
//! Every port call and every save passes two points, before and after its
//! effect. A test can crash the supervisor at any of them. The world itself
//! checks the rules that must hold at all times.
#![allow(dead_code)]

use runnerlanes_guard::handoff::JitConfig;
use runnerlanes_guard::trust::{AllowedRepository, Eligible, Listed, Policy};
use runnerlanes_guard::Destination;
use runnerlanes_supervisor::lock::SupervisorLock;
use runnerlanes_supervisor::ports::*;
use runnerlanes_supervisor::record::{decode, encode};
use runnerlanes_supervisor::service::{Command, Ports, Service, Turn};
use runnerlanes_supervisor::state::{Profile, Record, State, Status, Work, WorkerId};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Write};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

pub const ORIGIN: &str = "https://api.example.test";
pub const OTHER_ORIGIN: &str = "https://other.example.test";
pub const DAY: Duration = Duration::from_secs(24 * 60 * 60);

pub fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

pub fn native() -> Profile {
    Profile::new("win", 7, Destination::Native, "pc-win", "pc-win-open").unwrap()
}

/// The guest on the same machine, for another repository.
pub fn guest() -> Profile {
    Profile::new("wsl", 8, Destination::Guest, "pc-wsl", "pc-wsl-open").unwrap()
}

pub struct Registration {
    pub name: String,
    pub repository: u64,
    pub labels: BTreeSet<String>,
    pub online: bool,
    pub busy: bool,
    created: Duration,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Process {
    Waiting,
    Running,
    Gone,
}

pub struct Facts {
    pub now: Duration,
    pub saved: Record,
    pub runners: BTreeMap<u64, Registration>,
    pub processes: BTreeMap<u64, Process>,
    pub areas: BTreeSet<u64>,
    pub calls: Vec<String>,
    /// Jobs that wait for a runner with both labels.
    pub queued: u32,
    pub served: u32,
    /// Registrations that the supervisor asked GitHub to create.
    mine: BTreeSet<u64>,
    /// Numbers whose start reported success.
    accepted: BTreeSet<u64>,
    next_id: u64,
    points: usize,
    pub crash_at: Option<usize>,

    pub visibility: Option<&'static str>,
    pub origin: &'static str,
    /// Origin of the API that the adapter contacts.
    pub contacted: &'static str,
    /// The adapter contacts another API as soon as the launcher started.
    pub moves_after_start: bool,
    pub answered_id: Option<u64>,
    /// Every GitHub call fails.
    pub offline: bool,
    /// Inspecting answers "not found" for everything, as after lost access.
    pub hidden: bool,
    pub register: VecDeque<RegisterError>,
    /// An uncertain answer, although the registration was created.
    pub lose_answer: bool,
    /// Answer a registration with the ID zero.
    pub zero_id: bool,
    /// Only this GitHub call fails.
    pub failing: &'static str,
    /// This GitHub call takes effect once, and its answer is lost.
    pub unanswered: &'static str,
    /// GitHub refuses this label change for good.
    pub refused: &'static str,
    /// The repository turns public while the launcher starts.
    pub public_after_start: bool,
    /// Repositories that the policy lists from the next start on.
    pub allowed: Vec<u64>,
    /// Process identities, as the system reports them.
    pub identities: BTreeMap<u64, String>,
    /// GitHub removes a finished runner this much later.
    pub removal_time: Duration,
    leaving: BTreeMap<u64, Duration>,
    /// The listing shows an earlier state.
    pub old_list: Option<Vec<Runner>>,
    pub retry_after: Option<Duration>,
    /// Accept a removal without performing it yet.
    pub delay_removal: bool,
    /// Assign a job between the inspection and the removal.
    pub assign_late: bool,
    pub start: VecDeque<StartError>,
    /// Runners exit at once without a job.
    pub exits_early: bool,
    pub never_online: bool,
    pub broken_pipe: bool,
    pub liveness: Option<Liveness>,
    pub clean_fails: bool,
    pub save_fails: bool,
    /// Processes take this long to end.
    pub exit_time: Duration,
    ending: BTreeMap<u64, Duration>,
}

impl Facts {
    fn end(&mut self, number: u64) {
        self.ending.insert(number, self.now + self.exit_time);
        self.end_due();
    }

    fn end_due(&mut self) {
        let due: Vec<u64> = self
            .ending
            .iter()
            .filter_map(|(number, time)| (*time <= self.now).then_some(*number))
            .collect();
        for number in due {
            self.ending.remove(&number);
            self.processes.insert(number, Process::Gone);
        }
    }

    /// Crash points passed so far.
    pub fn points(&self) -> usize {
        self.points
    }
}

#[derive(Clone)]
pub struct World(pub Rc<RefCell<Facts>>);

/// The payload of a simulated crash.
struct Crash;

impl World {
    pub fn new() -> Self {
        Self(Rc::new(RefCell::new(Facts {
            now: Duration::ZERO,
            saved: Record::first("slot-a", native()).unwrap(),
            runners: BTreeMap::new(),
            processes: BTreeMap::new(),
            areas: BTreeSet::new(),
            calls: Vec::new(),
            queued: 0,
            served: 0,
            mine: BTreeSet::new(),
            accepted: BTreeSet::new(),
            next_id: 101,
            points: 0,
            crash_at: None,
            visibility: Some("private"),
            origin: ORIGIN,
            contacted: ORIGIN,
            moves_after_start: false,
            answered_id: None,
            offline: false,
            hidden: false,
            register: VecDeque::new(),
            lose_answer: false,
            zero_id: false,
            failing: "",
            unanswered: "",
            refused: "",
            public_after_start: false,
            allowed: vec![7, 8],
            identities: BTreeMap::new(),
            removal_time: Duration::ZERO,
            leaving: BTreeMap::new(),
            old_list: None,
            retry_after: None,
            delay_removal: false,
            assign_late: false,
            start: VecDeque::new(),
            exits_early: false,
            never_online: false,
            broken_pipe: false,
            liveness: None,
            clean_fails: false,
            save_fails: false,
            exit_time: Duration::ZERO,
            ending: BTreeMap::new(),
        })))
    }

    pub fn with<T>(&self, change: impl FnOnce(&mut Facts) -> T) -> T {
        change(&mut self.0.borrow_mut())
    }

    fn point(&self) {
        let crash = self.with(|w| {
            w.points += 1;
            w.crash_at == Some(w.points)
        });
        if crash {
            // Unlike a panic, this prints nothing.
            resume_unwind(Box::new(Crash));
        }
    }

    fn call<T>(&self, name: &str, effect: impl FnOnce(&mut Facts) -> T) -> T {
        self.point();
        let result = self.with(|w| {
            w.calls.push(name.to_owned());
            effect(w)
        });
        self.point();
        result
    }

    fn github<T>(
        &self,
        name: &str,
        effect: impl FnOnce(&mut Facts) -> T,
    ) -> Result<T, Unavailable> {
        self.call(name, |w| {
            let down = w.offline || name == w.failing;
            let retry_after = w.retry_after;
            let lost = name == w.unanswered;
            if lost {
                w.unanswered = "";
            }
            (!down)
                .then(|| effect(w))
                .filter(|_| !lost)
                .ok_or(Unavailable { retry_after })
        })
    }

    fn label(
        &self,
        name: &str,
        listed: &Listed<'_>,
        runner: u64,
        change: impl FnOnce(&mut BTreeSet<String>),
    ) -> Result<(), LabelError> {
        let refused = self.with(|w| w.refused == name);
        let result = self.github(name, |w| {
            assert!(w.mine.contains(&runner));
            if let Some(runner) = w.runners.get_mut(&runner) {
                assert_eq!(runner.repository, listed.repository());
                if !refused {
                    change(&mut runner.labels);
                }
            }
        });
        match result {
            Ok(()) if refused => Err(LabelError::Refused),
            other => other.map_err(LabelError::Unavailable),
        }
    }

    /// Give the supervisor's registration another name.
    pub fn rename(&self, name: &str) {
        self.with(|w| {
            let id = *w.mine.last().unwrap();
            w.runners.get_mut(&id).unwrap().name = name.into();
        });
    }

    /// The registrations of a repository as they are now.
    pub fn listing(&self, repository: u64) -> Vec<Runner> {
        self.with(|w| {
            let runners = w.runners.iter().filter(|(_, r)| r.repository == repository);
            runners.map(|(id, r)| view(*id, r)).collect()
        })
    }

    /// Add a registration that the supervisor does not know.
    pub fn stranger(&self, id: u64, name: &str, repository: u64) {
        self.with(|w| {
            let created = w.now;
            w.runners.insert(
                id,
                Registration {
                    name: name.into(),
                    repository,
                    labels: BTreeSet::new(),
                    online: true,
                    busy: false,
                    created,
                },
            );
        });
    }

    /// Let GitHub assign waiting jobs and remove abandoned registrations.
    pub fn assign(&self) {
        self.with(|w| {
            w.end_due();
            let now = w.now;
            let leaving = std::mem::take(&mut w.leaving);
            for (id, time) in leaving {
                if time <= now {
                    w.runners.remove(&id);
                } else {
                    w.leaving.insert(id, time);
                }
            }
            for runner in w.runners.values_mut() {
                let open = runner.labels.len() == 2 && runner.online && !runner.busy;
                if open && w.queued > 0 {
                    runner.busy = true;
                    w.queued -= 1;
                }
            }
            w.runners
                .retain(|_, r| r.online || r.busy || now < r.created + DAY);
        });
    }

    /// Finish the running job. The runner exits and GitHub removes it.
    pub fn finish(&self) {
        self.with(|w| {
            let busy: Vec<u64> = w
                .runners
                .iter()
                .filter_map(|(id, r)| r.busy.then_some(*id))
                .collect();
            for id in busy {
                let runner = w.runners.get_mut(&id).unwrap();
                (runner.busy, runner.online) = (false, false);
                let number = number(&runner.name);
                if w.removal_time.is_zero() {
                    w.runners.remove(&id);
                } else {
                    w.leaving.insert(id, w.now + w.removal_time);
                }
                w.end(number);
                w.served += 1;
            }
        });
    }

    /// End every process, as a restart of the machine does.
    pub fn reboot(&self) {
        self.with(|w| {
            w.ending.clear();
            for process in w.processes.values_mut() {
                *process = Process::Gone;
            }
            for runner in w.runners.values_mut() {
                runner.online = false;
            }
        });
    }

    /// Nothing is left, apart from up to `areas` work areas whose start was
    /// never confirmed.
    pub fn is_empty(&self, areas: usize) -> bool {
        self.with(|w| {
            w.runners.is_empty()
                && w.areas.len() <= areas
                && w.processes.values().all(|p| *p == Process::Gone)
        })
    }

    pub fn count(&self, name: &str) -> usize {
        self.with(|w| w.calls.iter().filter(|call| *call == name).count())
    }
}

fn number(runner: &str) -> u64 {
    runner.rsplit('-').next().unwrap().parse().unwrap()
}

fn view(id: u64, registration: &Registration) -> Runner {
    Runner {
        id,
        name: registration.name.clone(),
        online: registration.online,
        busy: registration.busy,
    }
}

fn jit() -> JitConfig {
    JitConfig::new(&format!("eyAg{}", "A".repeat(32))).unwrap()
}

impl Registrar for World {
    fn api_origin(&self) -> &str {
        self.with(|w| w.contacted)
    }

    fn repository(&mut self, listed: &Listed<'_>) -> Result<Repository, Unavailable> {
        let repository = listed.repository();
        self.github("repository", |w| Repository {
            api_origin: w.origin.into(),
            id: Some(w.answered_id.unwrap_or(repository)),
            visibility: w.visibility.map(Into::into),
        })
    }

    fn register(
        &mut self,
        listed: &Listed<'_>,
        eligible: &Eligible<'_>,
        work: &Work,
    ) -> Result<(u64, JitConfig), RegisterError> {
        assert_eq!(eligible.repository(), work.profile.repository());
        assert_eq!(listed.repository(), work.profile.repository());
        self.call("register", |w| {
            assert_eq!(w.visibility, Some("private"), "registered in public");
            let retry_after = w.retry_after;
            if w.offline {
                return Err(RegisterError::Uncertain { retry_after });
            }
            if let Some(error) = w.register.pop_front() {
                return Err(error);
            }
            assert!(
                w.runners.keys().all(|id| !w.mine.contains(id)),
                "a second registration for the slot"
            );
            let id = w.next_id;
            w.next_id += 1;
            w.mine.insert(id);
            w.runners.insert(
                id,
                Registration {
                    name: work.runner_name.clone(),
                    repository: work.profile.repository(),
                    labels: BTreeSet::from([work.profile.purpose().to_owned()]),
                    online: false,
                    busy: false,
                    created: w.now,
                },
            );
            if std::mem::take(&mut w.lose_answer) {
                return Err(RegisterError::Uncertain { retry_after });
            }
            Ok((if w.zero_id { 0 } else { id }, jit()))
        })
    }

    fn inspect(&mut self, listed: &Listed<'_>, runner: u64) -> Result<Option<Runner>, Unavailable> {
        self.github("inspect", |w| {
            let found = w
                .runners
                .get(&runner)
                .filter(|r| r.repository == listed.repository() && !w.hidden)
                .map(|r| view(runner, r));
            if w.assign_late && found.as_ref().is_some_and(|r| r.online) {
                w.assign_late = false;
                w.runners.get_mut(&runner).unwrap().busy = true;
            }
            found
        })
    }

    fn list(&mut self, listed: &Listed<'_>) -> Result<Vec<Runner>, Unavailable> {
        let current = self.listing(listed.repository());
        self.github("list", |w| w.old_list.clone().unwrap_or(current))
    }

    fn open(
        &mut self,
        listed: &Listed<'_>,
        eligible: &Eligible<'_>,
        runner: u64,
        label: &str,
    ) -> Result<(), LabelError> {
        assert_eq!(listed.repository(), eligible.repository());
        assert_eq!(self.with(|w| w.visibility), Some("private"));
        self.label("open", listed, runner, |labels| {
            labels.insert(label.into());
        })
    }

    fn close(&mut self, listed: &Listed<'_>, runner: u64, label: &str) -> Result<(), LabelError> {
        self.label("close", listed, runner, |labels| {
            labels.remove(label);
        })
    }

    fn remove(&mut self, listed: &Listed<'_>, runner: u64) -> Result<Removal, Unavailable> {
        self.github("remove", |w| {
            assert!(w.mine.contains(&runner), "removed a stranger");
            if let Some(runner) = w.runners.get(&runner) {
                assert_eq!(runner.repository, listed.repository());
            }
            if w.runners.get(&runner).is_some_and(|r| r.busy) {
                return Removal::Refused;
            }
            if w.delay_removal {
                return Removal::Accepted;
            }
            if let Some(runner) = w.runners.remove(&runner) {
                // An idle runner exits when its registration is gone.
                w.end(number(&runner.name));
            }
            Removal::Accepted
        })
    }
}

/// The launcher's input. Dropping it starts the runner if it is complete.
pub struct Input {
    world: World,
    number: u64,
    text: Vec<u8>,
}

impl Write for Input {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.world.with(|w| w.broken_pipe) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.world.point();
        self.text.extend(bytes);
        self.world.point();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        let started = JitConfig::receive(self.text.as_slice()).is_ok();
        self.world.with(|w| {
            let runs = started && !w.exits_early;
            if runs {
                w.processes.insert(self.number, Process::Running);
            } else {
                w.end(self.number);
            }
            if runs && !w.never_online {
                let mut runners = w.runners.values_mut();
                if let Some(runner) = runners.find(|r| number(&r.name) == self.number) {
                    runner.online = true;
                }
            }
        });
    }
}

impl WorkerHost for World {
    type Input = Input;

    fn start(
        &mut self,
        work: &Work,
        eligible: &Eligible<'_>,
    ) -> Result<(WorkerId, Input), StartError> {
        assert_eq!(eligible.repository(), work.profile.repository());
        self.point();
        let started = self.with(|w| {
            w.calls.push("start".into());
            if let Some(error) = w.start.pop_front() {
                return Err(error);
            }
            assert!(
                w.processes.values().all(|p| *p == Process::Gone),
                "two workers use the slot"
            );
            assert!(
                w.runners.keys().all(|id| !w.mine.contains(id)),
                "an earlier registration remains"
            );
            if !w.areas.insert(work.number) {
                return Err(StartError::AreaExists);
            }
            assert!(
                w.processes.insert(work.number, Process::Waiting).is_none(),
                "a number was used twice"
            );
            w.accepted.insert(work.number);
            let identity = format!("boot-1:{}", work.number);
            w.identities.insert(work.number, identity.clone());
            if w.moves_after_start {
                w.contacted = OTHER_ORIGIN;
            }
            if w.public_after_start {
                w.visibility = Some("public");
            }
            Ok(identity)
        });
        let result = started.map(|identity| {
            let input = Input {
                world: self.clone(),
                number: work.number,
                text: Vec::new(),
            };
            (WorkerId::new(&identity).unwrap(), input)
        });
        self.point();
        result
    }

    fn probe(&mut self, number: u64, worker: Option<&WorkerId>) -> Liveness {
        self.call("probe", |w| {
            let known = w.identities.get(&number).map(String::as_str);
            w.liveness.unwrap_or(match w.processes.get(&number) {
                None | Some(Process::Gone) => Liveness::Gone,
                // The process ID belongs to something else now.
                Some(_) if worker.is_some() && worker.map(WorkerId::as_str) != known => {
                    Liveness::Unknown
                }
                Some(_) => Liveness::Alive,
            })
        })
    }

    fn clean(&mut self, number: u64) -> Result<(), CleanFailed> {
        self.call("clean", |w| {
            let process = w.processes.get(&number);
            assert!(matches!(process, None | Some(Process::Gone)));
            assert!(w.accepted.contains(&number), "cleaned a foreign area");
            if w.clean_fails {
                return Err(CleanFailed);
            }
            w.areas.remove(&number);
            Ok(())
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct DiskFull;

impl Store for World {
    type Error = DiskFull;

    fn record(&self) -> Record {
        self.with(|w| w.saved.clone())
    }

    fn save(&mut self, record: &Record) -> Result<(), DiskFull> {
        assert_eq!(decode(&encode(record)).as_ref(), Ok(record));
        self.point();
        self.with(|w| {
            if w.save_fails {
                return Err(DiskFull);
            }
            w.saved = record.clone();
            Ok(())
        })?;
        self.point();
        Ok(())
    }
}

impl Clock for World {
    fn now(&self) -> Duration {
        self.with(|w| w.now)
    }
}

pub type Synthetic = Service<World, World, World, World>;

/// A world with a supervisor that can crash and start again.
pub struct Rig {
    pub world: World,
    pub service: Option<Synthetic>,
    path: PathBuf,
}

impl Rig {
    pub fn new(test: &str) -> Self {
        let name = format!("runnerlanes-{test}-{}.lock", std::process::id());
        let mut rig = Self {
            world: World::new(),
            service: None,
            path: std::env::temp_dir().join(name),
        };
        rig.restart();
        rig
    }

    /// Start a supervisor from the saved record. The lock has to be free.
    pub fn restart(&mut self) {
        self.service = None;
        let lock = SupervisorLock::acquire(&self.path).unwrap();
        let allow = |id| AllowedRepository {
            id,
            trust_domain: "team".into(),
        };
        let allowed = self.world.with(|w| w.allowed.clone());
        let policy = Policy::new(ORIGIN, allowed.into_iter().map(allow).collect()).unwrap();
        let world = || self.world.clone();
        let ports = Ports {
            registrar: world(),
            host: world(),
            store: world(),
            clock: world(),
        };
        self.service = Some(Service::new(lock, policy, ports));
    }

    pub fn service(&mut self) -> &mut Synthetic {
        self.service.as_mut().unwrap()
    }

    /// Run a step. If it crashes, drop the supervisor and start a new one.
    fn survive<T>(&mut self, step: impl FnOnce(&mut Synthetic) -> T) -> Option<T> {
        let service = self.service.as_mut().unwrap();
        match catch_unwind(AssertUnwindSafe(|| step(service))) {
            Ok(result) => Some(result),
            Err(payload) if payload.is::<Crash>() => {
                self.restart();
                None
            }
            Err(payload) => resume_unwind(payload),
        }
    }

    pub fn command(&mut self, command: Command) {
        if let Some(result) = self.survive(|service| service.command(command)) {
            result.unwrap();
        }
    }

    /// One turn. Time passes only while the supervisor waits.
    pub fn turn(&mut self) -> Option<Turn> {
        let turn = self.survive(|service| service.turn().unwrap());
        if let Some(Turn::Wait(time)) = turn {
            self.world.with(|w| w.now += time);
        }
        self.world.assign();
        turn
    }

    pub fn status(&self) -> Status {
        self.service.as_ref().unwrap().status()
    }

    pub fn state(&self) -> State {
        self.status().state
    }

    /// Take turns until the condition holds.
    pub fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..2000 {
            if done(self) {
                return;
            }
            self.turn();
        }
        let status = self.service().status();
        panic!("never reached: {what}, {status:?}");
    }

    pub fn until_state(&mut self, state: State) {
        self.until(&format!("{state:?}"), |rig| rig.state() == state);
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.service = None;
        let _ = std::fs::remove_file(&self.path);
    }
}
