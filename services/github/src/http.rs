//! One request at a time to one origin. Nothing is repeated or redirected.

use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use reqwest::{redirect, retry, Method};
use runnerlanes_guard::secrecy::Secret;
use serde_json::Value;
use std::io::Read;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const VERSION: &str = "2026-03-10";
/// Limit for name resolution, the connection and its encryption.
const CONNECT: Duration = Duration::from_secs(10);
/// GitHub asks for at least this wait if a limit names no other one.
const SHORTEST_LIMIT: Duration = Duration::from_secs(60);
/// A longer wait is not a plausible answer.
const LONGEST_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// Why a request had no usable answer. It holds no text, because an error of the
/// HTTP library contains the URL, and an answer can repeat what it got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// GitHub did not get the request.
    NotSent,
    /// GitHub may have acted on the request.
    Unknown,
    /// GitHub answered with this status, and it is not the expected one.
    Status(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Problem {
    pub cause: Cause,
    pub retry_after: Option<Duration>,
}

impl Problem {
    /// The status of an answer that settles the request. One that asks for a wait
    /// is about the number of requests.
    pub fn settled(&self) -> Option<u16> {
        match self.cause {
            Cause::Status(status) if self.retry_after.is_none() => Some(status),
            _ => None,
        }
    }
}

impl From<Cause> for Problem {
    fn from(cause: Cause) -> Self {
        Self {
            cause,
            retry_after: None,
        }
    }
}

pub struct Call<'a> {
    pub method: Method,
    /// Path and query. The caller checks every part of it.
    pub path: String,
    pub body: Option<Value>,
    /// The only status that counts as a success.
    pub expected: u16,
    /// Read at most this much. Zero leaves the body alone.
    pub limit: usize,
    /// Time for the whole exchange, including the body.
    pub time: Duration,
    pub credential: &'a Secret,
}

pub struct Api {
    client: Client,
    /// Start of every URL. Only tests can make it differ from the origin.
    base: String,
}

impl Api {
    /// `None` means that the system's TLS library is not usable.
    pub fn new(origin: &str) -> Option<Self> {
        Self::build(origin, true)
    }

    /// Lead a test to a server on this machine.
    #[cfg(test)]
    pub fn loopback(base: &str) -> Self {
        assert!(base.starts_with("http://127.0.0.1:"));
        Self::build(base, false).unwrap()
    }

    fn build(base: &str, https_only: bool) -> Option<Self> {
        let client = Client::builder()
            .https_only(https_only)
            .redirect(redirect::Policy::none())
            // Without this, variables such as `HTTPS_PROXY` are used.
            .no_proxy()
            // A kept connection can close while it is used, which makes the
            // library send the request again.
            .pool_max_idle_per_host(0)
            .retry(retry::never())
            .connect_timeout(CONNECT)
            .user_agent("runnerlanes-github")
            .build()
            .ok()?;
        Some(Self {
            client,
            base: base.to_owned(),
        })
    }

    pub fn send(&self, call: Call<'_>) -> Result<Vec<u8>, Problem> {
        let authorization = bearer(call.credential).ok_or(Cause::NotSent)?;
        let mut request: RequestBuilder = self
            .client
            .request(call.method, format!("{}{}", self.base, call.path))
            // The client's own limit would start again with every read.
            .timeout(call.time)
            .header(AUTHORIZATION, authorization)
            .header("accept", "application/vnd.github+json")
            .header("cache-control", "no-cache")
            .header("x-github-api-version", VERSION);
        if let Some(body) = &call.body {
            request = request.json(body);
        }
        let response = request.send().map_err(|error| {
            if error.is_builder() || error.is_connect() {
                Cause::NotSent
            } else {
                Cause::Unknown
            }
        })?;
        let status = response.status().as_u16();
        if status != call.expected {
            return Err(Problem {
                cause: Cause::Status(status),
                retry_after: wait(status, response.headers(), SystemTime::now()),
            });
        }
        read(response, call.limit).ok_or(Cause::Unknown.into())
    }
}

/// The complete body, or nothing.
fn read(response: Response, limit: usize) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    if limit > 0 {
        let mut limited = response.take(limit as u64 + 1);
        limited.read_to_end(&mut body).ok()?;
    }
    (body.len() <= limit).then_some(body)
}

fn bearer(credential: &Secret) -> Option<HeaderValue> {
    let credential = credential.expose();
    if !credential.iter().all(u8::is_ascii_graphic) {
        return None;
    }
    let mut value = HeaderValue::from_bytes(&[b"Bearer ", credential].concat()).ok()?;
    // Debug output shows a fixed word instead.
    value.set_sensitive(true);
    Some(value)
}

/// The wait that GitHub asks for with a failure.
fn wait(status: u16, headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let number = |name| text(name).and_then(|text| text.trim().parse::<u64>().ok());
    // Compare times from GitHub with each other, so a wrong local clock does not
    // matter.
    let now = text("date").and_then(seconds).unwrap_or_else(|| {
        let now = now.duration_since(UNIX_EPOCH);
        now.map_or(0, |now| now.as_secs())
    });
    let until_date = || {
        let date = text("retry-after").and_then(seconds)?;
        Some(date.saturating_sub(now))
    };
    let until_reset = || {
        if number("x-ratelimit-remaining")? != 0 {
            return None;
        }
        number("x-ratelimit-reset")?
            .checked_sub(now)
            .filter(|seconds| *seconds > 0)
    };
    number("retry-after")
        .or_else(until_date)
        .or_else(until_reset)
        .map(Duration::from_secs)
        .or((status == 403 || status == 429).then_some(SHORTEST_LIMIT))
        .map(|wait| wait.min(LONGEST_WAIT))
}

/// Seconds since 1970 of a date such as `Sun, 06 Nov 1994 08:49:37 GMT`.
fn seconds(date: &str) -> Option<u64> {
    const MONTHS: &str = "JanFebMarAprMayJunJulAugSepOctNovDec";
    let words: Vec<&str> = date.split(' ').collect();
    let [_, day, month, year, time, "GMT"] = words[..] else {
        return None;
    };
    let month = MONTHS
        .find(month)
        .filter(|at| month.len() == 3 && at % 3 == 0)? as u64
        / 3;
    let (day, year) = (day.parse::<u64>().ok()?, year.parse::<u64>().ok()?);
    let time: Vec<u64> = time
        .split(':')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    let [hour, minute, second] = time[..] else {
        return None;
    };
    let plausible = (1970..=9999).contains(&year)
        && (1..=31).contains(&day)
        && hour < 24
        && minute < 60
        && second <= 60;
    if !plausible {
        return None;
    }
    // Count from March, so that the leap day is the last day of a year.
    let (year, month) = if month < 2 {
        (year - 1, month + 10)
    } else {
        (year, month - 2)
    };
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1;
    // 1 January 1970 is day 719,468 of this count.
    Some(((days - 719_468) * 24 + hour) * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_gets_ten_seconds() {
        assert_eq!(CONNECT, Duration::from_secs(10));
    }

    #[test]
    fn dates_are_read() {
        for (date, expected) in [
            ("Thu, 01 Jan 1970 00:00:00 GMT", Some(0)),
            ("Sun, 06 Nov 1994 08:49:37 GMT", Some(784_111_777)),
            ("Tue, 29 Feb 2028 23:59:59 GMT", Some(1_835_481_599)),
            ("Wed, 01 Mar 2028 00:00:00 GMT", Some(1_835_481_600)),
            ("Thu, 31 Dec 2026 12:00:00 GMT", Some(1_798_718_400)),
            ("Sun, 06 anF 1994 08:49:37 GMT", None),
            ("Sun, 06 Nov 1994 08:49:37 CET", None),
            ("Sun, 06 Nov 1994 25:49:37 GMT", None),
            ("Sun, 06 Nov 1969 08:49:37 GMT", None),
            ("1994-11-06T08:49:37Z", None),
            ("", None),
        ] {
            assert_eq!(seconds(date), expected, "{date}");
        }
    }

    #[test]
    fn the_credential_has_no_debug_output() {
        let credential = Secret::new("a".repeat(40)).unwrap();
        let value = bearer(&credential).unwrap();
        assert!(value.as_bytes().ends_with(&[b'a'; 40]));
        assert_eq!(format!("{value:?}"), "Sensitive");
    }

    #[test]
    fn the_wait_comes_from_the_answer() {
        // The local clock is an hour late.
        let now = UNIX_EPOCH + Duration::from_secs(784_111_777 - 3600);
        let date = ("date", "Sun, 06 Nov 1994 08:49:37 GMT");
        let none = ("x-ratelimit-remaining", "0");
        let reset = ("x-ratelimit-reset", "784112077");
        type Headers<'a> = &'a [(&'static str, &'static str)];
        let cases: &[(u16, Headers, Option<u64>)] = &[
            (403, &[], Some(60)),
            (429, &[], Some(60)),
            (401, &[], None),
            (404, &[], None),
            (503, &[], None),
            (403, &[("retry-after", "7")], Some(7)),
            (503, &[("retry-after", "120")], Some(120)),
            (429, &[("retry-after", "7"), none, reset, date], Some(7)),
            (403, &[none, reset, date], Some(300)),
            // Without GitHub's time, the local clock has to do.
            (403, &[none, reset], Some(3900)),
            (
                403,
                &[("x-ratelimit-remaining", "5"), reset, date],
                Some(60),
            ),
            // The reset is over.
            (
                403,
                &[none, ("x-ratelimit-reset", "784111777"), date],
                Some(60),
            ),
            (
                503,
                &[("retry-after", "Sun, 06 Nov 1994 08:51:37 GMT"), date],
                Some(120),
            ),
            // This date is over, which is the same as zero seconds.
            (
                503,
                &[("retry-after", "Sun, 06 Nov 1994 08:49:07 GMT"), date],
                Some(0),
            ),
            (
                503,
                &[("retry-after", "Sun, 06 Nov 1994 08:49:37 GMT")],
                Some(3600),
            ),
            (403, &[("retry-after", "soon")], Some(60)),
            (403, &[("retry-after", "-5")], Some(60)),
            (
                403,
                &[("retry-after", "18446744073709551615")],
                Some(86_400),
            ),
            (
                403,
                &[none, ("x-ratelimit-reset", "18446744073709551615"), date],
                Some(86_400),
            ),
        ];
        for (status, headers, expected) in cases {
            let mut map = HeaderMap::new();
            for (name, value) in *headers {
                map.insert(*name, HeaderValue::from_static(value));
            }
            let expected = expected.map(Duration::from_secs);
            assert_eq!(wait(*status, &map, now), expected, "{status} {headers:?}");
        }
    }
}
