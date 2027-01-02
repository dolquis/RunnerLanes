//! What GitHub says about the run, and how it gets from one step to the next.

use crate::api::{self, Tools, STALE};
use runnerlanes_guard::secrecy::Secret;
use runnerlanes_guard::trust::Request;
use runnerlanes_selector::{Reply, MAX_AGE};
use std::io;
use std::thread;
use std::time::Duration;

/// Facts for the guard. `None` means unknown, which refuses the request.
#[derive(Clone, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Facts {
    pub event: String,
    pub repository: Option<u64>,
    pub visibility: Option<String>,
    pub head_repository: Option<u64>,
    pub author: Option<String>,
    pub actor: Option<String>,
    pub triggering_actor: Option<String>,
}

fn word(text: &str) -> Option<String> {
    (text != "?").then(|| text.to_owned())
}

fn number(text: &str) -> Option<u64> {
    text.parse().ok()
}

impl Facts {
    /// The event that started the run. It can be older than a rerun.
    pub fn from_event(event: &str, words: &str) -> Option<Self> {
        let words: Vec<&str> = words.trim_end().split(' ').collect();
        let [repository, visibility, head, author] = words[..] else {
            return None;
        };
        let pull_request = event == "pull_request";
        Some(Self {
            event: event.to_owned(),
            repository: number(repository),
            visibility: word(visibility),
            head_repository: number(head).filter(|_| pull_request),
            author: word(author).filter(|_| pull_request),
            ..Self::default()
        })
    }

    /// The same facts with every gap filled in favor of the request. If the
    /// guard still refuses it, no lookup can change that.
    pub fn at_best(&self) -> Self {
        let user = || Some("User".to_owned());
        Self {
            visibility: self.visibility.clone().or(Some("private".to_owned())),
            head_repository: self.head_repository.or(self.repository),
            author: self.author.clone().or_else(user),
            actor: user(),
            triggering_actor: user(),
            ..self.clone()
        }
    }

    pub fn request<'a>(&'a self, mode: &'a str, api_origin: &'a str) -> Request<'a> {
        Request {
            mode,
            api_origin,
            event: &self.event,
            repository: self.repository,
            visibility: self.visibility.as_deref(),
            head_repository: self.head_repository,
            author: self.author.as_deref(),
            actor: self.actor.as_deref(),
            triggering_actor: self.triggering_actor.as_deref(),
        }
    }

    /// Complete the facts from the run and the repository as they are now.
    /// The sources must agree. Where they do not, the fact is unknown. Both
    /// answers must be as fresh as a listing. An unknown age also shows that
    /// this machine's clock is slow, and then no later age could be trusted.
    pub fn look_up(
        &self,
        tools: &Tools,
        run: &RunId<'_>,
        token: &Secret,
        limit: Duration,
    ) -> io::Result<Result<Self, Reply<'static>>> {
        let RunId { name, id, attempt } = run;
        let run_path = format!("repos/{name}/actions/runs/{id}");
        let repository_path = format!("repos/{name}");
        let (run, repository) = thread::scope(|scope| {
            let other = scope.spawn(|| tools.ask(&repository_path, api::REPOSITORY, token, limit));
            let run = tools.ask(&run_path, api::RUN, token, limit);
            let failed = |_| Err(io::Error::other("a lookup failed"));
            (run, other.join().unwrap_or_else(failed))
        });
        let (run, repository) = match (run?, repository?) {
            (Ok(run), Ok(repository)) => (run, repository),
            (Err(reply), _) | (_, Err(reply)) => return Ok(Err(reply)),
        };
        if [&run, &repository]
            .iter()
            .any(|a| a.age.is_none_or(|age| age > MAX_AGE))
        {
            return Ok(Err(STALE));
        }
        let run_words: Vec<&str> = run.words.trim_end().split(' ').collect();
        let repository_words: Vec<&str> = repository.words.trim_end().split(' ').collect();
        let (
            [event, run_attempt, run_repository, head, actor, triggering_actor],
            [repository_id, visibility],
        ) = (&run_words[..], &repository_words[..])
        else {
            return Ok(Err(Reply::Malformed));
        };
        let same = |id: Option<u64>| id.filter(|id| Some(*id) == self.repository);
        let confirmed = same(number(run_repository)).and(same(number(repository_id)));
        let head = number(head);
        let pull_request = self.event == "pull_request";
        Ok(Ok(Self {
            event: if *event == self.event {
                self.event.clone()
            } else {
                String::new()
            },
            repository: confirmed,
            visibility: word(visibility),
            head_repository: head.filter(|_| !pull_request || head == self.head_repository),
            author: self.author.clone(),
            actor: word(actor),
            // A later attempt says nothing about who started this one.
            triggering_actor: word(triggering_actor).filter(|_| run_attempt == attempt),
        }))
    }

    /// One line of words for the next step of the same job.
    pub fn save(&self, started: Duration) -> String {
        let number = |value: Option<u64>| value.map_or("?".to_owned(), |v| v.to_string());
        let word = |value: &Option<String>| value.clone().unwrap_or("?".to_owned());
        [
            started.as_millis().to_string(),
            self.event.clone(),
            number(self.repository),
            word(&self.visibility),
            number(self.head_repository),
            word(&self.author),
            word(&self.actor),
            word(&self.triggering_actor),
        ]
        .join(" ")
    }

    pub fn load(line: &str) -> Option<(Duration, Self)> {
        let words: Vec<&str> = line.split(' ').collect();
        let [started, event, repository, visibility, head, author, actor, triggering] = words[..]
        else {
            return None;
        };
        let facts = Self {
            event: event.to_owned(),
            repository: number(repository),
            visibility: word(visibility),
            head_repository: number(head),
            author: word(author),
            actor: word(actor),
            triggering_actor: word(triggering),
        };
        Some((Duration::from_millis(started.parse().ok()?), facts))
    }
}

/// The run as the runner's own variables name it.
pub struct RunId<'a> {
    pub name: &'a str,
    id: &'a str,
    attempt: &'a str,
}

impl<'a> RunId<'a> {
    /// The values become part of a URL, so only their plain forms pass.
    pub fn new(name: &'a str, id: &'a str, attempt: &'a str) -> Option<Self> {
        let plain = |part: &str| {
            let allowed = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
            !matches!(part, "" | "." | "..") && part.bytes().all(allowed)
        };
        let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        let (owner, repository) = name.split_once('/')?;
        let valid = plain(owner) && plain(repository) && digits(id) && digits(attempt);
        valid.then_some(Self { name, id, attempt })
    }
}
