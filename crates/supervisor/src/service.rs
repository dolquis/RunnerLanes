//! The loop that performs the state machine's actions.

use crate::lock::SupervisorLock;
use crate::ports::{Clock, Registrar, Repository, StartError, Store, WorkerHost};
use crate::state::{Action, Claim, Event, Machine, Profile, Record, Status, Step, Work};
use runnerlanes_guard::handoff::JitConfig;
use runnerlanes_guard::trust::{evaluate_listing, evaluate_registration};
use runnerlanes_guard::trust::{Eligible, Policy, RepositoryFacts};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

/// A validated request from an authorized operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Accept work. Also retries a blocked slot.
    Resume,
    /// Stop accepting work and let a running job finish.
    Pause,
    /// Change the profile after the current worker is gone.
    Switch(Profile),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    Acted,
    /// Nothing to do for this long.
    Wait(Duration),
    /// Nothing to do before a command.
    Rest,
}

/// The adapters that a service uses.
pub struct Ports<R, H, S, C> {
    pub registrar: R,
    pub host: H,
    pub store: S,
    pub clock: C,
}

/// The only writer of the record and the only owner of the slot.
///
/// Dropping the service leaves a running worker alone. The next service finds
/// it through the record.
pub struct Service<R, H: WorkerHost, S, C> {
    machine: Machine,
    policy: Policy,
    ports: Ports<R, H, S, C>,
    /// The answer that the next start is based on.
    repository: Option<Repository>,
    input: Option<H::Input>,
    config: Option<JitConfig>,
    unsaved: bool,
    _lock: SupervisorLock,
}

impl<R, H, S, C> Service<R, H, S, C>
where
    R: Registrar,
    H: WorkerHost,
    S: Store,
    C: Clock,
{
    /// Continue from the record that was loaded under this lock. Holding the lock
    /// does not mean that the slot is free.
    pub fn new(
        lock: SupervisorLock,
        policy: Policy,
        record: Record,
        ports: Ports<R, H, S, C>,
    ) -> Self {
        let machine = Machine::restore(record, ports.clock.now());
        Self {
            machine,
            policy,
            ports,
            repository: None,
            input: None,
            config: None,
            unsaved: true,
            _lock: lock,
        }
    }

    pub fn status(&self) -> Status {
        self.machine.status()
    }

    pub fn record(&self) -> &Record {
        self.machine.record()
    }

    /// Change the intent and save it. An error does not undo the change. The next
    /// turn saves it before it acts.
    pub fn command(&mut self, command: Command) -> Result<(), S::Error> {
        let now = self.ports.clock.now();
        match command {
            Command::Resume => self.machine.resume(now),
            Command::Pause => self.machine.pause(now),
            Command::Switch(profile) => self.machine.switch(profile, now),
        }
        self.settle()
    }

    /// Perform at most one action. An error means that the record could not be
    /// saved. Nothing else happens until it is.
    pub fn turn(&mut self) -> Result<Turn, S::Error> {
        if self.unsaved {
            self.settle()?;
        }
        let now = self.ports.clock.now();
        let action = match self.machine.next(now) {
            Step::Act(action) => action,
            Step::Until(time) => return Ok(Turn::Wait(time.saturating_sub(now))),
            Step::Rest => return Ok(Turn::Rest),
        };
        let event = self.perform(action);
        let before = self.machine.record().clone();
        self.machine.apply(event, self.ports.clock.now());
        if *self.machine.record() != before {
            self.settle()?;
        }
        Ok(Turn::Acted)
    }

    /// Run until every sender of commands is gone. A worker may still run then.
    pub fn serve(&mut self, commands: &Receiver<Command>) -> Result<(), S::Error> {
        loop {
            match commands.try_recv() {
                Ok(command) => {
                    self.command(command)?;
                    continue;
                }
                Err(TryRecvError::Disconnected) => return Ok(()),
                Err(TryRecvError::Empty) => {}
            }
            let received = match self.turn()? {
                Turn::Acted => continue,
                Turn::Wait(time) => commands.recv_timeout(time),
                Turn::Rest => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match received {
                Ok(command) => self.command(command)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    fn settle(&mut self) -> Result<(), S::Error> {
        self.unsaved = true;
        // A later retry must not start a worker with an old answer.
        let repository = self.repository.take();
        if !self.machine.needs_input() {
            self.input = None;
            self.config = None;
        }
        self.ports.store.save(self.machine.record())?;
        self.unsaved = false;
        self.repository = repository;
        Ok(())
    }

    fn perform(&mut self, action: Action) -> Event {
        let host = &mut self.ports.host;
        match (action, self.machine.record().work()) {
            (Action::Start, Some(work)) => {
                // The machine asks for a start right after the check.
                let answer = self.repository.take();
                let started = answer
                    .and_then(|answer| eligible(&self.policy, work.profile.repository(), &answer))
                    .ok_or(StartError::Failed)
                    .and_then(|eligible| host.start(work, &eligible));
                Event::Started(started.map(|(worker, input)| {
                    self.input = Some(input);
                    worker
                }))
            }
            (Action::HandOver, _) => {
                Event::HandedOver(match (self.config.take(), self.input.take()) {
                    (Some(config), Some(input)) => config.send(input).is_ok(),
                    _ => false,
                })
            }
            (Action::Probe, Some(work)) => {
                Event::Probed(host.probe(work.number, work.worker.as_ref()))
            }
            (Action::Clean, Some(work)) => Event::Cleaned(host.clean(work.number)),
            (Action::Release, _) => Event::Released,
            _ => self.call_github(action),
        }
    }

    fn call_github(&mut self, action: Action) -> Event {
        let registrar = &mut self.ports.registrar;
        let record = self.machine.record();
        let work = record.work();
        let profile = work.map_or(&record.profile, |work| &work.profile);
        let (id, label) = (profile.repository(), profile.acceptance());
        // Nothing may be sent to a destination that the policy does not list.
        let Ok(listed) = evaluate_listing(&self.policy, registrar.api_origin(), id) else {
            return Event::Unlisted;
        };
        let runner = work.map_or(0, runner);
        match (action, work) {
            (Action::Inspect, _) => Event::Inspected(registrar.inspect(&listed, runner)),
            (Action::Close, _) => Event::Closed(registrar.close(&listed, runner, label)),
            (Action::Remove, _) => Event::Removed(registrar.remove(&listed, runner)),
            (Action::Check | Action::Register | Action::Open, _) => {
                let repository = match registrar.repository(&listed) {
                    Ok(repository) => repository,
                    Err(error) => return Event::Checked(Err(error)),
                };
                let Some(eligible) = eligible(&self.policy, id, &repository) else {
                    return Event::Checked(Ok(false));
                };
                match (action, work) {
                    (Action::Register, Some(work)) => {
                        Event::Registered(registrar.register(&listed, &eligible, work).map(
                            |(id, config)| {
                                self.config = Some(config);
                                id
                            },
                        ))
                    }
                    (Action::Open, _) => {
                        Event::Opened(registrar.open(&listed, &eligible, runner, label))
                    }
                    _ => {
                        self.repository = Some(repository);
                        Event::Checked(Ok(true))
                    }
                }
            }
            _ => Event::Listed(registrar.list(&listed)),
        }
    }
}

/// The guard's decision about the repository that the profile names.
fn eligible<'a>(
    policy: &'a Policy,
    expected: u64,
    repository: &Repository,
) -> Option<Eligible<'a>> {
    let facts = RepositoryFacts {
        api_origin: &repository.api_origin,
        repository: repository.id,
        visibility: repository.visibility.as_deref(),
    };
    evaluate_registration(policy, &facts)
        .ok()
        .filter(|eligible| eligible.repository() == expected)
}

/// GitHub never assigns zero, so a missing ID matches no runner. The machine
/// asks for these actions only after an ID was saved.
fn runner(work: &Work) -> u64 {
    match work.claim {
        Claim::Runner(id) => id,
        Claim::None | Claim::Unconfirmed => 0,
    }
}
