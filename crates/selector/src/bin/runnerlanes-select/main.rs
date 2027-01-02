//! Selects routes inside the reusable workflow on a Linux hosted runner.
//!
//! `admit` evaluates the request with the job's own token. Only if it is
//! admitted does `list` run, in another step that has the inventory token.
//! Each ends with at most one output: `routes` or `failure`. Without an output,
//! the program did not reach a decision, and its exit code is not zero.

mod api;
mod config;
mod facts;
mod process;
#[cfg(test)]
mod tests;

use api::{Listing, Tools};
use config::Config;
use facts::{Facts, RunId};
use runnerlanes_guard::secrecy::Secret;
use runnerlanes_guard::trust::{self, Admitted, Vault};
use runnerlanes_planner::CheckRoute;
use runnerlanes_selector::{
    start, Choice, Failure, Fetch, Page, Progress, Reason, Reply, Setup, AUTO_BUDGET, PAGE_SIZE,
    REQUEST_TIMEOUT,
};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::process::ExitCode;
use std::time::Duration;

/// Time for `jq` to read local data outside automatic mode.
const LOCAL_LIMIT: Duration = Duration::from_secs(10);

/// Everything the program takes from its surroundings.
struct Host<'h> {
    variable: &'h dyn Fn(&str) -> Option<String>,
    /// A clock that never runs backwards and that both steps share.
    clock: &'h dyn Fn() -> io::Result<Duration>,
    tools: Tools,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Admit,
    List,
}

/// What a step found out. Each text holds only IDs from the configuration and
/// fixed codes.
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum Outcome {
    /// The next step may use the inventory token.
    Admitted {
        state: String,
    },
    Routes {
        json: String,
        table: String,
    },
    Failed {
        code: String,
        detail: String,
    },
}

fn main() -> ExitCode {
    let step = match std::env::args().nth(1).as_deref() {
        Some("admit") => Step::Admit,
        Some("list") => Step::List,
        _ => {
            eprintln!("usage: runnerlanes-select admit|list");
            return ExitCode::FAILURE;
        }
    };
    let host = Host {
        variable: &|name| std::env::var(name).ok(),
        clock: &uptime,
        tools: Tools {
            curl: "/usr/bin/curl",
            jq: "/usr/bin/jq",
            #[cfg(test)]
            redirect: String::new(),
        },
    };
    match host.decide(step).and_then(|outcome| host.report(outcome)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            println!("::error title=Route selection stopped::{}", problem.kind());
            ExitCode::FAILURE
        }
    }
}

/// Time since the machine started. Processes do not share an `Instant`.
fn uptime() -> io::Result<Duration> {
    let text = fs::read_to_string("/proc/uptime")?;
    let seconds = text.split(' ').next().and_then(|s| s.parse().ok());
    seconds
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

impl Host<'_> {
    fn get(&self, name: &str) -> String {
        (self.variable)(name).unwrap_or_default()
    }

    /// Where `admit` leaves the facts for `list`.
    fn state_file(&self) -> String {
        format!("{}/runnerlanes-facts", self.get("RUNNER_TEMP"))
    }

    fn decide(&self, step: Step) -> io::Result<Outcome> {
        let (started, facts) = match step {
            Step::Admit => ((self.clock)()?, None),
            Step::List => {
                let state = fs::read_to_string(self.state_file())?;
                let (started, facts) = Facts::load(&state).ok_or(io::ErrorKind::InvalidData)?;
                (started, Some(facts))
            }
        };
        let invalid = |detail: String| Outcome::Failed {
            code: "invalid_config".to_owned(),
            detail,
        };
        let text = self.get("CONFIG");
        // The runner hides each line of a secret. A line such as `{` would
        // then hide the output as well.
        if text.trim().contains(['\n', '\r']) {
            return Ok(invalid("write the configuration on one line".to_owned()));
        }
        // Without the configuration there is no fallback to name. If it takes
        // too long, the program ends without a result.
        let limit = self.local_limit(started)?;
        let Some(lines) = self.tools.decode(api::CONFIG, text.as_bytes(), limit)? else {
            return Ok(invalid("not valid JSON".to_owned()));
        };
        let config = match Config::parse(&lines) {
            Ok(config) => config,
            Err(place) => return Ok(invalid(place)),
        };
        let decided = config.open(|setup, trusted| match &facts {
            None => self.admit(setup, trusted, started),
            Some(facts) => self.list(setup, trusted, started, facts),
        });
        decided.unwrap_or_else(|problem| Ok(invalid(problem)))
    }

    /// Time since `started`. A start in the future would stop every limit.
    fn since(&self, started: Duration) -> io::Result<Duration> {
        let elapsed = (self.clock)()?.checked_sub(started);
        elapsed.ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    /// Time for `jq` to read local data. In automatic mode it is part of the
    /// budget.
    fn local_limit(&self, started: Duration) -> io::Result<Duration> {
        Ok(if self.get("MODE") == "auto" {
            AUTO_BUDGET.saturating_sub(self.since(started)?)
        } else {
            LOCAL_LIMIT
        })
    }

    fn admit(
        &self,
        setup: &Setup<'_>,
        trusted: &trust::Policy,
        started: Duration,
    ) -> io::Result<Outcome> {
        let elapsed = || self.since(started);
        let (mode, origin) = (self.get("MODE"), self.get("GITHUB_API_URL"));
        let payload = fs::read(self.get("GITHUB_EVENT_PATH"))?;
        let event = self.get("GITHUB_EVENT_NAME");
        let limit = self.local_limit(started)?;
        let (known, late) = match self.tools.decode(api::EVENT, &payload, limit) {
            Ok(words) => (
                Facts::from_event(&event, words.as_deref().unwrap_or_default())
                    .ok_or(io::ErrorKind::InvalidData)?,
                false,
            ),
            // The repository alone is enough to report the timeout.
            Err(problem) if problem.kind() == io::ErrorKind::TimedOut => {
                let repository = self.get("GITHUB_REPOSITORY_ID").parse().ok();
                let known = Facts {
                    event,
                    repository,
                    ..Facts::default()
                };
                (known, true)
            }
            Err(problem) => return Err(problem),
        };

        // Ask GitHub only if the answer matters.
        let best = known.at_best();
        let fetch = match start(setup, trusted, &best.request(&mode, &origin), elapsed()?) {
            Progress::Fetch(fetch) => fetch,
            other => return finish(other),
        };
        if late {
            return finish(fetch.reply(elapsed()?, Reply::TimedOut));
        }
        let (name, id) = (self.get("GITHUB_REPOSITORY"), self.get("GITHUB_RUN_ID"));
        let attempt = self.get("GITHUB_RUN_ATTEMPT");
        let run = RunId::new(&name, &id, &attempt).ok_or(io::ErrorKind::InvalidData)?;
        let limit = REQUEST_TIMEOUT.min(AUTO_BUDGET.saturating_sub(elapsed()?));
        let found = match Secret::new(self.get("GITHUB_TOKEN")) {
            Ok(token) => known.look_up(&self.tools, &run, &token, limit)?,
            Err(_) => Err(api::DENIED),
        };
        let facts = match found {
            Ok(facts) => facts,
            // The listing counts as unreadable for the same reason.
            Err(reply) => return finish(fetch.reply(elapsed()?, reply)),
        };
        match start(setup, trusted, &facts.request(&mode, &origin), elapsed()?) {
            Progress::Fetch(_) => Ok(Outcome::Admitted {
                state: facts.save(started),
            }),
            other => finish(other),
        }
    }

    fn list(
        &self,
        setup: &Setup<'_>,
        trusted: &trust::Policy,
        started: Duration,
        facts: &Facts,
    ) -> io::Result<Outcome> {
        let elapsed = || self.since(started);
        let (mode, origin) = (self.get("MODE"), self.get("GITHUB_API_URL"));
        let name = self.get("GITHUB_REPOSITORY");
        let run = RunId::new(&name, "0", "0").ok_or(io::ErrorKind::InvalidData)?;

        let mut progress = start(setup, trusted, &facts.request(&mode, &origin), elapsed()?);
        loop {
            progress = match progress {
                Progress::Fetch(fetch) => self.page(fetch, run.name, &elapsed)?,
                Progress::Wait(wait) => {
                    std::thread::sleep(wait.duration());
                    wait.resume(elapsed()?)
                }
                done => return finish(done),
            };
        }
    }

    fn page<'s, 'p>(
        &self,
        fetch: Fetch<'s, 'p>,
        name: &str,
        elapsed: &dyn Fn() -> io::Result<Duration>,
    ) -> io::Result<Progress<'s, 'p>> {
        let Ok(token) = self.read(fetch.admitted()) else {
            println!("The inventory token is missing.");
            return Ok(fetch.reply(elapsed()?, api::DENIED));
        };
        let path = format!(
            "repos/{name}/actions/runners?per_page={PAGE_SIZE}&page={}",
            fetch.page()
        );
        let answer = match self
            .tools
            .ask(&path, api::RUNNERS, &token, fetch.timeout())?
        {
            Ok(answer) => answer,
            Err(reply) => return Ok(fetch.reply(elapsed()?, reply)),
        };
        let Some(listing) = Listing::parse(&answer.words) else {
            return Ok(fetch.reply(elapsed()?, Reply::Malformed));
        };
        let page = Page {
            age: answer.age,
            total_count: listing.total,
            runners: &listing.runners(),
        };
        Ok(fetch.reply(elapsed()?, Reply::Page(page)))
    }

    /// Publish the outcome. A refusal and a failure are results as well.
    fn report(&self, outcome: Outcome) -> io::Result<()> {
        match outcome {
            Outcome::Admitted { state } => {
                fs::write(self.state_file(), state)?;
                self.append("GITHUB_OUTPUT", "admitted=true\n")
            }
            Outcome::Routes { json, table } => {
                println!("{table}");
                self.append("GITHUB_STEP_SUMMARY", &table)?;
                self.append("GITHUB_OUTPUT", &format!("routes={json}\n"))
            }
            Outcome::Failed { code, detail } => {
                println!("::error title=No routes ({code})::{detail}");
                self.append("GITHUB_OUTPUT", &format!("failure={code}\n"))
            }
        }
    }

    fn append(&self, variable: &str, text: &str) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.get(variable))?;
        file.write_all(text.as_bytes())
    }
}

/// The step's environment holds the inventory token.
impl Vault for Host<'_> {
    type Error = ();

    fn read(&self, _: &Admitted<'_>) -> Result<Secret, ()> {
        Secret::new(self.get("INVENTORY_TOKEN")).map_err(|_| ())
    }
}

fn finish(progress: Progress<'_, '_>) -> io::Result<Outcome> {
    match progress {
        Progress::Done(Ok(choices)) => Ok(routes(&choices)),
        Progress::Done(Err(failure)) => Ok(Outcome::Failed {
            code: failure.to_string(),
            detail: explain(failure).to_owned(),
        }),
        // `start` was called with the same facts before, or a request failed.
        Progress::Fetch(_) | Progress::Wait(_) => Err(io::Error::other("unfinished")),
    }
}

fn explain(failure: Failure) -> &'static str {
    match failure {
        Failure::UnknownMode => "The mode must be auto, local_only or hosted_only.",
        _ => "Local-only mode could not place every check. Hosted runners are not used instead.",
    }
}

/// IDs and codes need no escaping: the library accepts only plain characters.
fn routes(choices: &[Choice<'_>]) -> Outcome {
    let mut json = String::from("{");
    let mut table = String::from("| Check | Route | Reason |\n| --- | --- | --- |\n");
    let mut unreadable = None;
    for choice in choices {
        let (kind, id) = match choice.route {
            CheckRoute::Local(id) => ("local", id),
            CheckRoute::Hosted(id) => ("hosted", id),
        };
        let (check, reason) = (choice.check, choice.reason);
        let comma = if json.len() > 1 { "," } else { "" };
        let _ = write!(
            json,
            "{comma}\"{check}\":{{\"kind\":\"{kind}\",\"id\":\"{id}\",\"reason\":\"{reason}\"}}"
        );
        let _ = writeln!(table, "| {check} | {kind}: {id} | {reason} |");
        if let Reason::Unreadable(cause) = reason {
            unreadable = Some(cause);
        }
    }
    json.push('}');
    if let Some(cause) = unreadable {
        println!("::warning title=Local runners were not used ({cause})::The runner listing, or the lookup before it, could not be used, so every check uses a hosted runner. For access_denied, check whether the inventory token has expired.");
    }
    Outcome::Routes { json, table }
}
