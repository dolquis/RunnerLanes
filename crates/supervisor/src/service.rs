//! The loop that performs the state machine's actions.

use crate::lock::SupervisorLock;
use crate::ports::{Clock, RegisterError, Registrar, Repository, StartError, Store, WorkerHost};
use crate::state::{Action, Claim, Event, Machine, Profile, Record, Status, Step, Work};
use runnerlanes_guard::handoff::JitConfig;
use runnerlanes_guard::trust::{evaluate_registration, Eligible, Policy, RepositoryFacts};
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
    /// The answer that the current registration is based on.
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
        // A later retry must not register with an old answer.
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
        let Ports {
            registrar, host, ..
        } = &mut self.ports;
        let record = self.machine.record();
        let Some(work) = record.work() else {
            return match action {
                Action::List => Event::Listed(registrar.list(record.profile.repository())),
                _ => {
                    let id = record.profile.repository();
                    let answer = registrar.repository(id);
                    Event::Checked(answer.map(|repository| {
                        let eligible = eligible(&self.policy, id, Some(&repository)).is_some();
                        self.repository = Some(repository);
                        eligible
                    }))
                }
            };
        };
        let current = self.repository.as_ref();
        let repository = work.profile.repository();
        let label = work.profile.acceptance();
        match action {
            // The machine checks only while the slot is free.
            Action::List | Action::Check => Event::Listed(registrar.list(repository)),
            Action::Start => Event::Started(
                eligible(&self.policy, repository, current)
                    .ok_or(StartError::Failed)
                    .and_then(|eligible| host.start(work, &eligible))
                    .map(|(worker, input)| {
                        self.input = Some(input);
                        worker
                    }),
            ),
            Action::Register => Event::Registered(
                eligible(&self.policy, repository, current)
                    .ok_or(RegisterError::NotCreated { retry_after: None })
                    .and_then(|eligible| registrar.register(work, &eligible))
                    .map(|(id, config)| {
                        self.config = Some(config);
                        id
                    }),
            ),
            Action::HandOver => Event::HandedOver(match (self.config.take(), self.input.take()) {
                (Some(config), Some(input)) => config.send(input).is_ok(),
                _ => false,
            }),
            Action::Probe => Event::Probed(host.probe(work.number, work.worker.as_ref())),
            Action::Inspect => Event::Inspected(registrar.inspect(repository, runner(work))),
            Action::Open => Event::Opened(registrar.open(repository, runner(work), label)),
            Action::Close => Event::Closed(registrar.close(repository, runner(work), label)),
            Action::Remove => Event::Removed(registrar.remove(repository, runner(work))),
            Action::Clean => Event::Cleaned(host.clean(work.number)),
            Action::Release => Event::Released,
        }
    }
}

/// The guard's decision about the repository that the profile names.
fn eligible<'a>(
    policy: &'a Policy,
    expected: u64,
    repository: Option<&Repository>,
) -> Option<Eligible<'a>> {
    let repository = repository?;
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
