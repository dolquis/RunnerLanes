//! Runner listings spelled as JSON, decoded and passed to the selector library.
//! The decoder is test code. All names and responses are synthetic.

use runnerlanes_guard::trust::{self, AllowedRepository, Request};
use runnerlanes_planner::{Check, Environment, Policy, Target::*};
use runnerlanes_selector::{
    start, Binding, Label, Page, Progress, Reply, Runner, Setup, DEFAULT_LOCAL_WAIT,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

// Required fields have no default, so a body without them is not decoded.
#[derive(Deserialize)]
struct Listing {
    total_count: usize,
    runners: Vec<Registration>,
}

#[derive(Deserialize)]
struct Registration {
    id: u64,
    os: String,
    status: String,
    busy: bool,
    labels: Vec<Tag>,
}

#[derive(Deserialize)]
struct Tag {
    name: String,
    #[serde(rename = "type")]
    kind: String,
}

/// A response without its transport. `remaining` is `x-ratelimit-remaining`.
struct Response {
    status: u16,
    remaining: u32,
    retry_after: bool,
    body: String,
}

fn ok(body: Value) -> Response {
    Response {
        status: 200,
        remaining: 10,
        retry_after: false,
        body: body.to_string(),
    }
}

fn limited(status: u16, remaining: u32, retry_after: bool) -> Response {
    Response {
        status,
        remaining,
        retry_after,
        body: json!({"message": "synthetic"}).to_string(),
    }
}

const CANDIDATES: &[Environment] = &[Environment {
    id: "pc-linux",
    target: LinuxX64,
    capabilities: &[],
}];
const FALLBACKS: &[Environment] = &[Environment {
    id: "hosted-linux",
    target: LinuxX64,
    capabilities: &[],
}];
const CHECKS: &[Check] = &[Check {
    id: "linux",
    target: LinuxX64,
    capabilities: &[],
    candidates: &["pc-linux"],
    fallback: "hosted-linux",
    priority: 0,
}];
const BINDINGS: &[Binding] = &[Binding {
    candidate: "pc-linux",
    repository: 7,
    machine: "pc",
    purpose: "pc-wsl",
    acceptance: "open",
}];

/// Serve one response per request and return the reason for the only check.
fn reason(mode: &str, responses: &[Response]) -> String {
    let policy = Policy {
        version: 1,
        candidates: CANDIDATES,
        fallbacks: FALLBACKS,
        checks: CHECKS,
    };
    let setup = Setup::new(policy, BINDINGS, DEFAULT_LOCAL_WAIT).unwrap();
    let repository = AllowedRepository {
        id: 7,
        trust_domain: "synthetic".into(),
    };
    let origin = "https://api.example.test";
    let trusted = trust::Policy::new(origin, vec![repository]).unwrap();
    let person = Some("User");
    let request = Request {
        mode,
        api_origin: origin,
        event: "push",
        repository: Some(7),
        visibility: Some("private"),
        head_repository: Some(7),
        author: None,
        actor: person,
        triggering_actor: person,
    };

    let mut responses = responses.iter();
    let mut now = Duration::ZERO;
    let mut progress = start(&setup, &trusted, &request, now);
    loop {
        progress = match progress {
            Progress::Fetch(fetch) => {
                now += Duration::from_millis(100);
                let response = responses.next().expect("an unexpected request");
                answer(response, |reply| fetch.reply(now, reply))
            }
            Progress::Wait(wait) => {
                now += wait.duration();
                wait.resume(now)
            }
            Progress::Done(Ok(choices)) => break choices[0].reason.to_string(),
            Progress::Done(Err(failure)) => break format!("failed: {failure}"),
        }
    }
}

fn label(tag: &Tag) -> Label<'_> {
    Label {
        name: &tag.name,
        read_only: tag.kind == "read-only",
    }
}

fn answer<T>(response: &Response, pass: impl FnOnce(Reply<'_>) -> T) -> T {
    if response.status != 200 {
        return pass(Reply::Status {
            code: response.status,
            rate_limited: response.remaining == 0 || response.retry_after,
        });
    }
    let Ok(listing) = serde_json::from_str::<Listing>(&response.body) else {
        return pass(Reply::Malformed);
    };
    let labels: Vec<Vec<Label<'_>>> = listing
        .runners
        .iter()
        .map(|runner| runner.labels.iter().map(label).collect())
        .collect();
    let runners: Vec<Runner<'_>> = listing
        .runners
        .iter()
        .zip(&labels)
        .map(|(runner, labels)| Runner {
            id: runner.id,
            os: &runner.os,
            status: &runner.status,
            busy: runner.busy,
            labels,
        })
        .collect();
    pass(Reply::Page(Page {
        age: Some(Duration::ZERO),
        total_count: listing.total_count,
        runners: &runners,
    }))
}

fn registration(id: u64, purpose: &str) -> Value {
    json!({
        "id": id, "name": "synthetic", "os": "Linux", "status": "online",
        "busy": false, "ephemeral": true,
        "labels": [
            {"id": 1, "name": "self-hosted", "type": "read-only"},
            {"id": 2, "name": "X64", "type": "read-only"},
            {"id": 3, "name": purpose, "type": "custom"},
            {"id": 4, "name": "open", "type": "custom"},
        ],
    })
}

fn listing(total: usize, runners: Vec<Value>) -> Response {
    ok(json!({"total_count": total, "runners": runners}))
}

#[test]
fn a_listing_is_read_across_pages() {
    let strangers = || (100..200).map(|id| registration(id, "other")).collect();
    let pages = [
        listing(101, strangers()),
        listing(101, vec![registration(1, "pc-wsl")]),
    ];
    assert_eq!(reason("auto", &pages), "assigned");
    let missing = [listing(101, strangers()), listing(101, vec![])];
    assert_eq!(reason("auto", &missing), "incomplete");
    assert_eq!(reason("local_only", &missing), "failed: incomplete");
}

#[test]
fn a_runner_that_registers_again_is_found() {
    let back = || listing(1, vec![registration(1, "pc-wsl")]);
    assert_eq!(reason("auto", &[listing(0, vec![]), back()]), "assigned");
    assert_eq!(
        reason("local_only", &[listing(0, vec![]), back()]),
        "assigned"
    );
}

#[test]
fn refused_responses_and_partial_bodies_are_told_apart() {
    for (response, code) in [
        (limited(403, 10, false), "access_denied"),
        (limited(403, 0, false), "rate_limited"),
        (limited(403, 10, true), "rate_limited"),
        (limited(429, 10, false), "rate_limited"),
        (limited(503, 10, false), "unavailable"),
    ] {
        assert_eq!(reason("auto", &[response]), code);
    }
    for field in ["id", "os", "status", "busy", "labels"] {
        let mut runner = registration(1, "pc-wsl");
        runner.as_object_mut().unwrap().remove(field);
        assert_eq!(reason("auto", &[listing(1, vec![runner])]), "malformed");
    }
    let cut = Response {
        body: "{\"total_count\":1,".into(),
        ..listing(1, vec![])
    };
    assert_eq!(reason("auto", &[cut]), "malformed");
}
