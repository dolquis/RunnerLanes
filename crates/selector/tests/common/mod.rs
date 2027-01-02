//! Synthetic policy, runners and a clock that advances only by script.
#![allow(dead_code)]

use runnerlanes_planner::{Check, CheckRoute, Environment, Policy, Target, Target::*};
use runnerlanes_selector::*;
use std::time::Duration;

pub const REPOSITORY: u64 = 7;
pub const ADMITTED: Access = Access::Admitted {
    repository: REPOSITORY,
};

pub const fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

pub const fn env(id: &'static str, target: Target) -> Environment<'static> {
    Environment {
        id,
        target,
        capabilities: &[],
    }
}

pub const fn bind(
    candidate: &'static str,
    machine: &'static str,
    purpose: &'static str,
) -> Binding<'static> {
    Binding {
        candidate,
        repository: REPOSITORY,
        machine,
        purpose,
        acceptance: "open",
    }
}

pub const fn check(
    id: &'static str,
    target: Target,
    candidates: &'static [&'static str],
    fallback: &'static str,
) -> Check<'static> {
    Check {
        id,
        target,
        capabilities: &[],
        candidates,
        fallback,
        priority: 0,
    }
}

pub const WINDOWS: Check = check(
    "windows",
    WindowsX64,
    &["pc-windows", "box-windows"],
    "hosted-windows",
);
pub const LINUX: Check = check("linux", LinuxX64, &["pc-linux"], "hosted-linux");
pub const FIXED: Check = check("fixed", LinuxX64, &[], "hosted-linux");

/// A PC with a native and a guest environment, and a second Windows machine.
pub const BINDINGS: &[Binding] = &[
    bind("pc-windows", "pc", "pc-win"),
    bind("pc-linux", "pc", "pc-wsl"),
    bind("box-windows", "box", "box-win"),
];

const CANDIDATES: &[Environment] = &[
    env("pc-windows", WindowsX64),
    env("pc-linux", LinuxX64),
    env("box-windows", WindowsX64),
];
const FALLBACKS: &[Environment] = &[
    env("hosted-windows", WindowsX64),
    env("hosted-linux", LinuxX64),
];

pub const fn policy(checks: &'static [Check<'static>]) -> Policy<'static> {
    Policy {
        version: 1,
        candidates: CANDIDATES,
        fallbacks: FALLBACKS,
        checks,
    }
}

pub fn setup(checks: &'static [Check<'static>]) -> Setup<'static> {
    Setup::new(policy(checks), BINDINGS, DEFAULT_LOCAL_WAIT).unwrap()
}

const fn label(name: &'static str, read_only: bool) -> Label<'static> {
    Label { name, read_only }
}

pub fn runner(
    id: u64,
    os: &'static str,
    arch: &'static str,
    purpose: &'static str,
) -> Runner<'static> {
    Runner {
        id,
        os,
        status: "online",
        busy: false,
        labels: Vec::leak(vec![
            label("self-hosted", true),
            label(arch, true),
            label(purpose, false),
            label("open", false),
        ]),
    }
}

pub fn pc_windows() -> Runner<'static> {
    runner(1, "Windows", "X64", "pc-win")
}

pub fn pc_linux() -> Runner<'static> {
    runner(2, "Linux", "X64", "pc-wsl")
}

pub fn box_windows() -> Runner<'static> {
    runner(3, "Windows", "X64", "box-win")
}

pub fn busy(runner: Runner<'static>) -> Runner<'static> {
    Runner {
        busy: true,
        ..runner
    }
}

pub fn offline(runner: Runner<'static>) -> Runner<'static> {
    Runner {
        status: "offline",
        ..runner
    }
}

pub fn closed(runner: Runner<'static>) -> Runner<'static> {
    let kept = runner.labels.iter().filter(|label| label.name != "open");
    Runner {
        labels: Vec::leak(kept.copied().collect()),
        ..runner
    }
}

pub fn part(total_count: usize, runners: &[Runner<'static>]) -> Reply<'static> {
    Reply::Page(Page {
        age: Some(Duration::ZERO),
        total_count,
        runners: Vec::leak(runners.to_vec()),
    })
}

pub fn page(runners: &[Runner<'static>]) -> Reply<'static> {
    part(runners.len(), runners)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Did {
    Fetched(usize),
    Waited(Duration),
}

#[derive(Debug)]
pub struct Outcome {
    pub result: Result<Vec<Choice<'static>>, Failure>,
    pub did: Vec<Did>,
    pub elapsed: Duration,
}

/// Run a batch. Each script entry is the time one request takes and its reply.
/// The last entry repeats. A caller enforces the timeout, so a slower request
/// ends there.
pub fn run(
    setup: &Setup<'static>,
    mode: Mode,
    access: Access,
    script: &[(Duration, Reply<'static>)],
) -> Outcome {
    let mut elapsed = Duration::ZERO;
    let mut did = Vec::new();
    let mut script = script.iter().copied().peekable();
    let mut progress = start(setup, mode, access, elapsed);
    loop {
        progress = match progress {
            Progress::Fetch(fetch) => {
                did.push(Did::Fetched(fetch.page()));
                let entry = script.next().expect("an unexpected request");
                if script.peek().is_none() {
                    script = Vec::leak(vec![entry]).iter().copied().peekable();
                }
                let (time, reply) = entry;
                let reply = if time > fetch.timeout() {
                    Reply::TimedOut
                } else {
                    reply
                };
                elapsed += time.min(fetch.timeout());
                fetch.reply(elapsed, reply)
            }
            Progress::Wait(wait) => {
                did.push(Did::Waited(wait.duration()));
                elapsed += wait.duration();
                wait.resume(elapsed)
            }
            Progress::Done(result) => {
                return Outcome {
                    result,
                    did,
                    elapsed,
                }
            }
        };
    }
}

/// Run with an admitted request and replies that take 100 ms each.
pub fn admitted(setup: &Setup<'static>, mode: Mode, replies: &[Reply<'static>]) -> Outcome {
    let script: Vec<_> = replies.iter().map(|&reply| (ms(100), reply)).collect();
    run(setup, mode, ADMITTED, &script)
}

/// `check=route:reason` for each choice.
pub fn show(outcome: &Outcome) -> Vec<String> {
    let choices = outcome.result.as_ref().unwrap();
    let text = |choice: &Choice| {
        let route = match choice.route {
            CheckRoute::Local(id) | CheckRoute::Hosted(id) => id,
        };
        format!("{}={route}:{}", choice.check, choice.reason)
    };
    choices.iter().map(text).collect()
}
