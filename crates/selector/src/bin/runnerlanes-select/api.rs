//! Requests to one fixed service through `curl`, decoded by `jq`.

use crate::config::{split, API_ORIGIN};
use crate::process;
use runnerlanes_guard::secrecy::Secret;
use runnerlanes_selector::{Label, Page, Reply, Runner};
use std::io;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A page of 100 runners with many labels stays far below this.
const BODY_LIMIT: usize = 1 << 20;
/// `curl` gives up this long before it is killed.
const GRACE: Duration = Duration::from_millis(50);
const CONFIG_LIMIT: usize = 1 << 20;

pub const CONFIG: &str = concat!(include_str!("jq/common.jq"), include_str!("jq/config.jq"));
pub const EVENT: &str = concat!(include_str!("jq/common.jq"), include_str!("jq/event.jq"));
pub const RUN: &str = concat!(include_str!("jq/common.jq"), include_str!("jq/run.jq"));
pub const REPOSITORY: &str = concat!(
    include_str!("jq/common.jq"),
    include_str!("jq/repository.jq")
);
pub const RUNNERS: &str = concat!(include_str!("jq/common.jq"), include_str!("jq/runners.jq"));

pub struct Tools {
    pub curl: &'static str,
    pub jq: &'static str,
    /// Leads tests to a server on this machine. A real build has no such field.
    #[cfg(test)]
    pub redirect: String,
}

/// A response with status 200.
struct Body {
    json: Vec<u8>,
    age: Option<Duration>,
}

/// The same response in plain words.
pub struct Answer {
    pub words: String,
    /// `None` means unknown.
    pub age: Option<Duration>,
}

impl Tools {
    /// Decode one JSON document. `None` means that it is not what the program
    /// expects. The tool's own messages could repeat its input, so they are
    /// dropped.
    pub fn decode(
        &self,
        program: &str,
        json: &[u8],
        limit: Duration,
    ) -> io::Result<Option<String>> {
        let mut jq = Command::new(self.jq);
        jq.args(["--raw-output", "--slurp", program]);
        let Some(done) = process::run(&mut jq, json, CONFIG_LIMIT, limit)? else {
            return Err(io::ErrorKind::TimedOut.into());
        };
        let complete = done.code == Some(0) && !done.overflow;
        Ok(String::from_utf8(done.stdout).ok().filter(|_| complete))
    }

    /// Get `path` and decode it within `limit`. The error is the reply to pass
    /// on.
    pub fn ask(
        &self,
        path: &str,
        program: &str,
        token: &Secret,
        limit: Duration,
    ) -> io::Result<Result<Answer, Reply<'static>>> {
        let started = Instant::now();
        let body = match self.get(path, token, limit)? {
            Ok(body) => body,
            Err(reply) => return Ok(Err(reply)),
        };
        let received = Instant::now();
        let left = limit.saturating_sub(started.elapsed());
        Ok(match self.decode(program, &body.json, left) {
            Ok(Some(words)) => Ok(Answer {
                words,
                age: body.age.map(|age| age.saturating_add(received.elapsed())),
            }),
            Ok(None) => Err(Reply::Malformed),
            Err(problem) if problem.kind() == io::ErrorKind::TimedOut => Err(Reply::TimedOut),
            Err(problem) => return Err(problem),
        })
    }

    fn get(
        &self,
        path: &str,
        token: &Secret,
        limit: Duration,
    ) -> io::Result<Result<Body, Reply<'static>>> {
        let Ok(token) = std::str::from_utf8(token.expose()) else {
            return Ok(Err(DENIED));
        };
        if !is_plain(token) {
            return Ok(Err(DENIED));
        }
        // The token travels on standard input. Arguments are public on Linux.
        #[allow(unused_mut)]
        let mut config = format!(
            "url = \"{API_ORIGIN}/{path}\"\n\
             header = \"Authorization: Bearer {token}\"\n"
        );
        #[cfg(test)]
        config.push_str(&self.redirect);

        // Zero would mean no limit.
        let patience = limit.saturating_sub(GRACE).max(Duration::from_millis(1));
        let seconds = format!("{:.3}", patience.as_secs_f64());
        let size = BODY_LIMIT.to_string();
        let mut curl = Command::new(self.curl);
        // `--disable` must come first. Redirects are off without `--location`.
        curl.args(["--disable", "--config", "-", "--silent", "--globoff"])
            .args(["--proto", "=https", "--tlsv1.2", "--noproxy", "*"])
            .args(["--max-time", &seconds, "--max-filesize", &size])
            .args(["--user-agent", "runnerlanes-select"])
            .args(["--header", "Accept: application/vnd.github+json"])
            .args(["--header", "X-GitHub-Api-Version: 2026-03-10"])
            .args(["--header", "Cache-Control: no-cache"])
            .args(["--write-out", WRITE_OUT]);
        let Some(done) = process::run(&mut curl, config.as_bytes(), BODY_LIMIT, limit)? else {
            return Ok(Err(Reply::TimedOut));
        };
        let received = SystemTime::now();
        Ok(match done.code {
            _ if done.overflow => Err(Reply::Malformed),
            Some(0) => {
                let status = Status::parse(&String::from_utf8_lossy(&done.stderr));
                match status {
                    Some(status) if status.code == 200 => Ok(Body {
                        json: done.stdout,
                        age: status.date.and_then(|date| age(date, received)),
                    }),
                    Some(status) => Err(Reply::Status {
                        code: status.code,
                        rate_limited: status.rate_limited,
                    }),
                    None => Err(Reply::Malformed),
                }
            }
            Some(28) => Err(Reply::TimedOut),
            Some(63) => Err(Reply::Malformed),
            _ => Err(Reply::Disconnected),
        })
    }
}

/// A page without an age is never used, whatever it holds.
pub const STALE: Reply<'static> = Reply::Page(Page {
    age: None,
    total_count: 0,
    runners: &[],
});

pub const DENIED: Reply<'static> = Reply::Status {
    code: 401,
    rate_limited: false,
};

/// Whether a token can stand inside quotes in a `curl` configuration. Its
/// length and its other characters are up to GitHub, which has changed them.
pub fn is_plain(token: &str) -> bool {
    token
        .bytes()
        .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
}

const WRITE_OUT: &str = "%{stderr}%{http_code}\n%header{date}\n%header{retry-after}\n\
                         %header{x-ratelimit-remaining}\n";

pub struct Status {
    code: u16,
    /// Seconds since 1970.
    date: Option<u64>,
    pub rate_limited: bool,
}

impl Status {
    pub fn parse(text: &str) -> Option<Self> {
        let mut lines = text.split('\n');
        let code = lines.next()?.parse().ok()?;
        let date = http_date(lines.next()?);
        let waits = !lines.next()?.is_empty();
        let exhausted = lines.next()? == "0";
        Some(Self {
            code,
            date,
            rate_limited: waits || exhausted,
        })
    }
}

/// Seconds since 1970 for the date format that HTTP requires of servers, such
/// as `Sun, 06 Nov 1994 08:49:37 GMT`.
pub fn http_date(text: &str) -> Option<u64> {
    let (_, rest) = text.split_once(", ")?;
    let words: Vec<&str> = rest.split(' ').collect();
    let [day, month, year, time, "GMT"] = words[..] else {
        return None;
    };
    let number = |text: &str, length: usize| -> Option<u64> {
        let digits = text.len() == length && text.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| text.parse().ok())?
    };
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = months.iter().position(|name| *name == month)? as u64;
    let (day, year) = (number(day, 2)?, number(year, 4)?);
    let clock: Vec<&str> = time.split(':').collect();
    let [hour, minute, second] = clock[..] else {
        return None;
    };
    let (hour, minute, second) = (number(hour, 2)?, number(minute, 2)?, number(second, 2)?);
    if year < 1970 || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Count from March, so that a leap day ends the year.
    let (year, month) = if month < 2 {
        (year - 1, month + 10)
    } else {
        (year, month - 2)
    };
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (month * 153 + 2) / 5 + day;
    Some(((days - 719_469) * 24 + hour) * 3600 + minute * 60 + second)
}

/// How old a response is by this machine's clock. The server drops fractions
/// of a second, so a correct clock never shows a negative age. A small one
/// counts as a second. A larger one proves that the clock is slow, and a slow
/// clock makes old responses look new.
pub fn age(date: u64, received: SystemTime) -> Option<Duration> {
    let received = received.duration_since(UNIX_EPOCH).ok()?;
    let date = Duration::from_secs(date);
    let second = Duration::from_secs(1);
    match received.checked_sub(date) {
        Some(age) => Some(age),
        None if date - received <= second => Some(second),
        None => None,
    }
}

/// One decoded page. Its words are safe to compare but still not printed.
pub struct Listing<'t> {
    pub total: usize,
    rows: Vec<(Runner<'t>, Vec<Label<'t>>)>,
}

impl<'t> Listing<'t> {
    pub fn parse(text: &'t str) -> Option<Self> {
        let mut lines = text.lines();
        let total = lines.next()?.strip_prefix("total ")?.parse().ok()?;
        let mut rows = Vec::new();
        loop {
            let words: Vec<&str> = lines.next()?.split(' ').collect();
            match words[..] {
                ["runner", id, os, status, busy, labels] => {
                    let label = |text: &'t str| -> Option<Label<'t>> {
                        let name = text.get(1..)?;
                        let read_only = text.starts_with('+');
                        Some(Label { name, read_only })
                    };
                    let runner = Runner {
                        id: id.parse().ok()?,
                        os,
                        status,
                        busy: busy.parse().ok()?,
                        labels: &[],
                    };
                    let labels = split(labels)?
                        .into_iter()
                        .map(label)
                        .collect::<Option<_>>()?;
                    rows.push((runner, labels));
                }
                ["end"] => return Some(Self { total, rows }),
                _ => return None,
            }
        }
    }

    pub fn runners(&self) -> Vec<Runner<'_>> {
        self.rows
            .iter()
            .map(|(runner, labels)| Runner { labels, ..*runner })
            .collect()
    }
}
