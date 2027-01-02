//! Requests to a synthetic API on this machine. No test needs a network.

mod server;

use super::*;
use runnerlanes_guard::trust::{
    evaluate_listing, evaluate_registration, AllowedRepository, Policy, RepositoryFacts,
};
use runnerlanes_guard::Destination;
use runnerlanes_supervisor::lock::SupervisorLock;
use runnerlanes_supervisor::ports::{CleanFailed, Clock, Liveness, StartError, Store, WorkerHost};
use runnerlanes_supervisor::service::{Command, Ports, Service, Turn};
use runnerlanes_supervisor::state::{
    Claim, Outcome, Profile, Reason, Record, Stage, State, WorkerId,
};
use server::{Reply, Request, Server};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet as Set;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const ORIGIN: &str = "https://api.example.test";
const ID: u64 = 7;
const RUNNER: u64 = 21;
const RUNNER_NAME: &str = "rl-slot-a-1";
const OPEN: &str = "pc-win-open";
const REPOSITORY: &str = "/repos/synthetic/private";

fn credential() -> String {
    "a".repeat(40)
}

struct Keys(Option<String>);

impl RegistrationVault for Keys {
    type Error = ();

    fn read_for_registration(&self, listed: &Listed<'_>) -> Result<Secret, ()> {
        assert_eq!(listed.repository(), ID);
        let value = self.0.clone().ok_or(())?;
        Secret::new(value).map_err(drop)
    }
}

fn policy() -> Policy {
    let allowed = AllowedRepository {
        id: ID,
        trust_domain: "team".into(),
    };
    Policy::new(ORIGIN, vec![allowed]).unwrap()
}

fn names(name: &str) -> BTreeMap<u64, RepositoryName> {
    let name = RepositoryName::new(name).unwrap();
    BTreeMap::from([(ID, name)])
}

fn client(server: &Server) -> GitHub<Keys> {
    let Ok(mut client) = GitHub::new(ORIGIN, names("synthetic/private"), Keys(Some(credential())))
    else {
        panic!("no client");
    };
    client.api = Api::loopback(&server.base);
    client
}

fn profile() -> Profile {
    Profile::new("win", ID, Destination::Native, "pc-win", OPEN).unwrap()
}

fn work() -> Work {
    Work {
        number: 1,
        runner_name: RUNNER_NAME.into(),
        profile: profile(),
        worker: None,
        claim: Claim::None,
        stage: Stage::Registering,
        outcome: Outcome::NoJob,
        opened: false,
        removing: false,
    }
}

fn jit() -> String {
    format!("eyAg{}", "A".repeat(32))
}

fn repository() -> Value {
    json!({ "id": ID, "name": "private", "private": true, "visibility": "private" })
}

fn runner(id: u64) -> Value {
    json!({
        "id": id, "name": format!("rl-slot-a-{id}"), "os": "unknown", "status": "online",
        "busy": false, "labels": [{ "name": "pc-win", "type": "custom" }],
    })
}

fn registration() -> Value {
    json!({
        "runner": { "id": RUNNER, "name": RUNNER_NAME, "status": "offline", "busy": false },
        "encoded_jit_config": jit(),
    })
}

/// Every operation with its result in short words, and the number of requests
/// that precede its own one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Operation {
    Repository,
    Register,
    Open,
    Inspect,
    List,
    Close,
    Remove,
}

use Operation::*;
const ALL: [Operation; 7] = [Repository, Register, Open, Inspect, List, Close, Remove];

impl Operation {
    fn confirms(self) -> bool {
        matches!(self, List | Close | Remove)
    }

    fn request(self) -> (&'static str, String) {
        let runners = format!("{REPOSITORY}/actions/runners");
        match self {
            Repository => ("GET", REPOSITORY.into()),
            Register => ("POST", format!("{runners}/generate-jitconfig")),
            Open => ("POST", format!("{runners}/{RUNNER}/labels")),
            Inspect => ("GET", format!("{runners}/{RUNNER}")),
            List => ("GET", format!("{runners}?per_page=100&page=1")),
            Close => ("DELETE", format!("{runners}/{RUNNER}/labels/{OPEN}")),
            Remove => ("DELETE", format!("{runners}/{RUNNER}")),
        }
    }

    fn success(self) -> Reply {
        match self {
            Repository => Reply::json(200, repository()),
            Register => Reply::json(201, registration()),
            Open | Close => Reply::json(200, json!({ "total_count": 0, "labels": [] })),
            Inspect => Reply::json(200, runner(RUNNER)),
            List => Reply::json(
                200,
                json!({ "total_count": 1, "runners": [runner(RUNNER)] }),
            ),
            Remove => Reply::empty(204),
        }
    }

    fn run(self, client: &mut GitHub<Keys>) -> String {
        let policy = policy();
        let listed = evaluate_listing(&policy, ORIGIN, ID).ok().unwrap();
        let facts = RepositoryFacts {
            api_origin: ORIGIN,
            repository: Some(ID),
            visibility: Some("private"),
        };
        let eligible = evaluate_registration(&policy, &facts).ok().unwrap();
        // `Debug` output of every answer, as a log would show it.
        match self {
            Repository => format!("{:?}", client.repository(&listed)),
            Register => format!("{:?}", client.register(&listed, &eligible, &work())),
            Open => format!("{:?}", client.open(&listed, &eligible, RUNNER, OPEN)),
            Inspect => format!("{:?}", client.inspect(&listed, RUNNER)),
            List => format!("{:?}", client.list(&listed)),
            Close => format!("{:?}", client.close(&listed, RUNNER, OPEN)),
            Remove => format!("{:?}", client.remove(&listed, RUNNER)),
        }
    }

    /// The word for a failure that says nothing about the result.
    fn unknown(self, retry_after: Option<u64>) -> String {
        let wait = retry_after.map(Duration::from_secs);
        let unavailable = format!("Unavailable {{ retry_after: {wait:?} }}");
        match self {
            Register => format!("Err(Uncertain {{ retry_after: {wait:?} }})"),
            Open | Close => format!("Err(Unavailable({unavailable}))"),
            _ => format!("Err({unavailable})"),
        }
    }

    /// The word for a failure after which GitHub changed nothing.
    fn refused(self, retry_after: Option<u64>) -> String {
        let wait = retry_after.map(Duration::from_secs);
        match self {
            Register => format!("Err(NotCreated {{ retry_after: {wait:?} }})"),
            _ => self.unknown(retry_after),
        }
    }
}

/// Answer the check of the name, and the operation's own request with `reply`.
fn answering(operation: Operation, reply: Reply) -> Server {
    Server::new(move |request| {
        if operation.confirms() && request.path == REPOSITORY {
            Reply::json(200, repository())
        } else {
            reply.clone()
        }
    })
}

#[test]
fn each_operation_sends_the_documented_request() {
    for operation in ALL {
        let server = answering(operation, operation.success());
        let result = operation.run(&mut client(&server));
        let expected = match operation {
            Repository => {
                r#"Ok(Repository { api_origin: "https://api.example.test", id: Some(7), visibility: Some("private") })"#
            }
            Register => "Ok((21, JitConfig(Secret([redacted]))))",
            Open | Close => "Ok(())",
            Inspect => {
                r#"Ok(Some(Runner { id: 21, name: "rl-slot-a-21", online: true, busy: false }))"#
            }
            List => r#"Ok([Runner { id: 21, name: "rl-slot-a-21", online: true, busy: false }])"#,
            Remove => "Ok(Accepted)",
        };
        assert_eq!(result, expected);

        let mut requests = server.requests();
        if operation.confirms() {
            let first = requests.remove(0);
            assert_eq!((&*first.method, &*first.path), ("GET", REPOSITORY));
        }
        assert_eq!(requests.len(), 1, "{operation:?}");
        let Request {
            method,
            path,
            headers,
            body,
        } = &requests[0];
        let (expected_method, expected_path) = operation.request();
        assert_eq!((&**method, path), (expected_method, &expected_path));
        for (name, value) in [
            ("authorization", format!("Bearer {}", credential())),
            ("accept", "application/vnd.github+json".into()),
            ("x-github-api-version", "2026-03-10".into()),
            ("cache-control", "no-cache".into()),
            ("user-agent", "runnerlanes-github".into()),
        ] {
            assert_eq!(headers.get(name), Some(&value));
        }
        let expected = match operation {
            Register => {
                json!({ "name": RUNNER_NAME, "runner_group_id": 1, "labels": ["pc-win"] })
            }
            Open => json!({ "labels": [OPEN] }),
            _ => Value::Null,
        };
        let sent = serde_json::from_slice(body).unwrap_or(Value::Null);
        assert_eq!(sent, expected, "{operation:?}");
    }
}

#[test]
fn every_refusal_has_one_meaning() {
    for operation in ALL {
        for status in [
            202, 301, 302, 307, 308, 400, 401, 403, 404, 409, 410, 422, 429, 500, 502, 503,
        ] {
            let server = answering(operation, Reply::json(status, json!({ "message": "no" })));
            let wait = matches!(status, 403 | 429).then_some(60);
            let expected = match (operation, status) {
                (Register, 409) => "Err(NameTaken)".into(),
                (Register, 300..=399 | 401 | 403 | 404 | 422 | 429) => operation.refused(wait),
                (Open, 404 | 422) | (Close, 422) => "Err(Refused)".into(),
                (Close, 404) => "Ok(())".into(),
                (Inspect, 404) => "Ok(None)".into(),
                (Remove, 404) => "Ok(Accepted)".into(),
                (Remove, 422) => "Ok(Refused)".into(),
                _ => operation.unknown(wait),
            };
            let result = operation.run(&mut client(&server));
            assert_eq!(result, expected, "{operation:?} {status}");
            let requests = 1 + usize::from(operation.confirms());
            assert_eq!(server.requests().len(), requests, "{operation:?} {status}");
        }
    }
}

#[test]
fn a_requested_wait_is_passed_on() {
    for operation in ALL {
        // An answer that settles the request in other cases does not do so here.
        for (status, value, wait) in [
            (404, "90", 90),
            (409, "90", 90),
            (422, "90", 90),
            (429, "90", 90),
            (503, "90", 90),
            (403, "99999999", 24 * 60 * 60),
        ] {
            let reply = Reply::empty(status).header("retry-after", value);
            let expected = if status == 503 {
                operation.unknown(Some(wait))
            } else {
                operation.refused(Some(wait))
            };
            let server = answering(operation, reply.clone());
            assert_eq!(operation.run(&mut client(&server)), expected);

            // The check of the name can be refused as well.
            if operation.confirms() {
                let server = Server::new(move |_| reply.clone());
                let result = operation.run(&mut client(&server));
                assert_eq!(result, operation.unknown(Some(wait)));
                assert_eq!(server.requests().len(), 1);
            }
        }
    }
}

#[test]
fn a_lost_answer_leads_to_no_second_request() {
    for operation in ALL {
        let cut = operation.success().cut();
        for reply in [Reply::hang_up(), cut] {
            // The status settles a change of the label. Its body is not read.
            let settled = reply.status.is_some() && matches!(operation, Open | Close);
            let server = answering(operation, reply);
            let result = operation.run(&mut client(&server));
            let expected = if settled {
                "Ok(())".into()
            } else {
                operation.unknown(None)
            };
            assert_eq!(result, expected, "{operation:?}");
            let requests = server.requests();
            assert_eq!(requests.len(), 1 + usize::from(operation.confirms()));
        }
    }
}

#[test]
fn an_answer_that_is_not_understood_is_not_used() {
    let without = |mut value: Value, field: &str| {
        value.as_object_mut().unwrap().remove(field);
        value
    };
    let with = |mut value: Value, field: &str, new: Value| {
        value[field] = new;
        value
    };
    let big = "x".repeat(MAX_ANSWER);
    let registered =
        |id: u64, name: &str| with(registration(), "runner", json!({ "id": id, "name": name }));
    let cases = [
        (Repository, json!([])),
        (Repository, with(repository(), "id", json!("7"))),
        (Repository, with(repository(), "description", json!(big))),
        (Inspect, without(runner(RUNNER), "busy")),
        (Inspect, without(runner(RUNNER), "status")),
        (Inspect, with(runner(RUNNER), "status", json!("asleep"))),
        (Inspect, with(runner(RUNNER), "busy", json!(null))),
        (Register, without(registration(), "encoded_jit_config")),
        (
            Register,
            with(registration(), "encoded_jit_config", json!("AAAA")),
        ),
        (
            Register,
            with(registration(), "encoded_jit_config", json!(big)),
        ),
        (Register, without(registration(), "runner")),
        (Register, registered(0, RUNNER_NAME)),
        (Register, registered(RUNNER, "someone-else")),
    ];
    for (operation, body) in cases {
        let status = if operation == Register { 201 } else { 200 };
        let server = answering(operation, Reply::json(status, body));
        let result = operation.run(&mut client(&server));
        assert_eq!(result, operation.unknown(None), "{operation:?}");
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn a_private_repository_needs_two_matching_fields() {
    for (private, visibility, expected) in [
        (json!(true), json!("private"), Some("private")),
        (json!(true), json!("internal"), Some("internal")),
        (json!(false), json!("public"), Some("public")),
        (json!(false), json!("private"), None),
        (json!(true), json!("public"), None),
        (json!(null), json!("private"), None),
        (json!(true), json!(null), None),
        (json!(true), json!("Private"), None),
        (json!(true), json!("a word from the answer"), None),
    ] {
        let body = json!({ "id": ID, "private": private, "visibility": visibility });
        let server = answering(Repository, Reply::json(200, body));
        let result = Repository.run(&mut client(&server));
        assert!(
            result.contains(&format!("visibility: {expected:?}")),
            "{result}"
        );
    }
}

#[test]
fn the_real_client_has_the_documented_limits() {
    let client = GitHub::new(ORIGIN, names("synthetic/private"), Keys(None)).unwrap();
    assert_eq!(client.listing, Duration::from_secs(120));
    assert_eq!(REQUEST, Duration::from_secs(30));
    assert_eq!((MAX_PAGES, PAGE_SIZE), (100, 100));
    assert_eq!((MAX_PAGE, MAX_ANSWER), (4 * 1024 * 1024, 1024 * 1024));
}

#[test]
fn an_answer_has_a_largest_size() {
    for (spaces, accepted) in [(0, true), (MAX_ANSWER, false)] {
        let server = answering(Repository, Reply::json(200, repository()).pad(spaces));
        let result = Repository.run(&mut client(&server));
        assert_eq!(result != Repository.unknown(None), accepted, "{spaces}");
    }
}

#[test]
fn a_listing_has_a_limit_for_all_pages() {
    // Each page alone is fast enough.
    let server = Server::new(|request| {
        if request.path == REPOSITORY {
            return Reply::json(200, repository());
        }
        std::thread::sleep(Duration::from_millis(100));
        let (_, page) = request.path.split_once("&page=").unwrap();
        let first = page.parse::<u64>().unwrap() * 100;
        let runners: Vec<Value> = (first..first + 100).map(runner).collect();
        Reply::json(200, json!({ "total_count": 10_000, "runners": runners }))
    });
    let mut client = client(&server);
    client.listing = Duration::from_millis(600);
    let start = Instant::now();
    assert_eq!(List.run(&mut client), List.unknown(None));
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(server.requests().len() < 10);
}

/// Answer a listing with these pages.
fn pages(pages: Vec<(usize, Vec<u64>)>) -> Server {
    Server::new(move |request| {
        let Some((_, page)) = request.path.split_once("&page=") else {
            return Reply::json(200, repository());
        };
        let page: usize = page.parse().unwrap();
        let (total, ids) = pages.get(page - 1).cloned().unwrap_or_default();
        let runners: Vec<Value> = ids.into_iter().map(runner).collect();
        Reply::json(200, json!({ "total_count": total, "runners": runners }))
    })
}

#[test]
fn a_listing_is_complete_or_an_error() {
    let ids = |from: u64, to: u64| (from..=to).collect::<Vec<_>>();
    let complete = [
        (vec![(0, vec![])], 1),
        (vec![(100, ids(1, 100))], 1),
        (vec![(101, ids(1, 100)), (101, ids(101, 101))], 2),
        (
            vec![
                (250, ids(1, 100)),
                (250, ids(101, 200)),
                (250, ids(201, 250)),
            ],
            3,
        ),
    ];
    for (answers, requests) in complete {
        let total = answers[0].0;
        let server = pages(answers);
        let result = List.run(&mut client(&server));
        assert!(result.starts_with("Ok"), "{result}");
        assert_eq!(result.matches("id: ").count(), total);
        assert_eq!(server.requests().len(), 1 + requests);
    }
    let incomplete = [
        // Fewer or more than announced.
        vec![(2, ids(1, 1))],
        vec![(1, vec![])],
        vec![(0, ids(1, 1))],
        vec![(101, ids(1, 100)), (101, vec![])],
        // The number changed in between.
        vec![(101, ids(1, 100)), (102, ids(101, 102))],
        vec![(102, ids(1, 100)), (101, ids(101, 101))],
        // One moved to the next page, and another one is missing.
        vec![(101, ids(1, 100)), (101, ids(100, 100))],
        vec![(2, vec![1, 1])],
        vec![(200, ids(1, 100)), (201, ids(101, 200))],
        vec![(50, ids(1, 100))],
        // The first page is not full, so the pages do not belong together.
        vec![(100, ids(1, 50)), (100, ids(51, 100))],
        // More pages than the limit.
        (0..=MAX_PAGES as u64)
            .map(|page| (10_001, ids(page * 100 + 1, page * 100 + 100)))
            .collect(),
    ];
    for answers in incomplete {
        let server = pages(answers.clone());
        let result = List.run(&mut client(&server));
        assert_eq!(result, List.unknown(None), "{:?}", answers[0]);
        assert!(server.requests().len() <= 1 + MAX_PAGES);
    }

    // The second page fails.
    let server = Server::new(|request| {
        if request.path.ends_with("&page=2") {
            return Reply::empty(429).header("retry-after", "90");
        }
        if request.path == REPOSITORY {
            return Reply::json(200, repository());
        }
        let runners: Vec<Value> = (1..=100).map(runner).collect();
        Reply::json(200, json!({ "total_count": 101, "runners": runners }))
    });
    let result = List.run(&mut client(&server));
    assert_eq!(result, List.unknown(Some(90)));

    // A runner in a state that this version does not know.
    let mut odd = runner(RUNNER);
    odd["status"] = json!("asleep");
    let body = json!({ "total_count": 1, "runners": [odd] });
    let server = answering(List, Reply::json(200, body));
    assert_eq!(List.run(&mut client(&server)), List.unknown(None));
}

#[test]
fn another_repository_with_the_same_name_is_left_alone() {
    let answers = [
        Reply::json(
            200,
            json!({ "id": 8, "private": true, "visibility": "private" }),
        ),
        Reply::json(200, json!({ "private": true, "visibility": "private" })),
        Reply::json(200, json!([])),
        // A renamed repository, or a credential that lost its access.
        Reply::empty(301).header("location", &format!("{REPOSITORY}-2")),
        Reply::empty(404),
        Reply::empty(401),
        Reply::hang_up(),
    ];
    for answer in answers {
        for operation in [List, Close, Remove] {
            // The other repository has no such runner.
            let first = answer.clone();
            let server = Server::new(move |request| match &*request.path {
                REPOSITORY => first.clone(),
                _ if request.method == "GET" => {
                    Reply::json(200, json!({ "total_count": 0, "runners": [] }))
                }
                _ => Reply::empty(404),
            });
            let result = operation.run(&mut client(&server));
            assert_eq!(result, operation.unknown(None), "{operation:?}");
            let requests = server.requests();
            assert_eq!(requests.len(), 1, "{operation:?}");
            assert_eq!(requests[0].path, REPOSITORY);
        }
    }
}

#[test]
fn nothing_is_sent_without_a_name_and_a_credential() {
    for operation in ALL {
        let server = answering(operation, operation.success());
        let mut unnamed = client(&server);
        unnamed.names = BTreeMap::new();
        let mut other_origin = client(&server);
        other_origin.origin = "https://other.example.test".into();
        let mut clients = vec![unnamed, other_origin];
        let split = format!("{0}\r\nx: {0}", "a".repeat(20));
        for value in [
            None,
            Some("short".into()),
            Some(split),
            Some("a b".repeat(9)),
        ] {
            let mut broken = client(&server);
            broken.vault = Keys(value);
            clients.push(broken);
        }
        for mut client in clients {
            assert_eq!(operation.run(&mut client), operation.refused(None));
        }
        // A label that would change the path.
        let policy = policy();
        let listed = evaluate_listing(&policy, ORIGIN, ID).ok().unwrap();
        for label in ["", ".", "..", "a/b", "a?b", "a#b", "a%2fb", "a b"] {
            let result = client(&server).close(&listed, RUNNER, label);
            assert_eq!(result, Err(LabelError::Refused));
        }
        assert!(server.requests().is_empty());
    }
}

#[test]
fn a_request_that_cannot_arrive_creates_nothing() {
    for operation in [Register, Inspect, Remove] {
        let server = answering(operation, operation.success());
        let mut client = client(&server);
        drop(server);
        assert_eq!(operation.run(&mut client), operation.refused(None));
    }
}

#[test]
fn only_names_that_fit_into_a_path_are_accepted() {
    for name in [
        "synthetic/private",
        "a/b",
        "Some-One_x/a.b-c_d",
        "a/.github",
    ] {
        assert!(RepositoryName::new(name).is_some(), "{name}");
    }
    let long = format!("{}/a", "a".repeat(40));
    let long_name = format!("a/{}", "a".repeat(101));
    for name in [
        "", "/", "a", "a/", "/a", "a/b/c", "a//b", "../a", "a/..", "a/.", "./a", "a.b/c", "a/b?c",
        "a/b#c", "a/b%2fc", "a/b c", "a/b\\c", "a/b@c", "a:b/c", "a/b\n", "a/é", &long, &long_name,
    ] {
        assert!(RepositoryName::new(name).is_none(), "{name}");
    }
}

#[test]
fn only_an_https_origin_is_accepted() {
    let new = |origin| GitHub::new(origin, BTreeMap::new(), Keys(None)).map(|client| client.origin);
    assert_eq!(new(ORIGIN).unwrap(), ORIGIN);
    for origin in [
        "",
        "api.example.test",
        "http://api.example.test",
        "https://api.example.test/",
        "https://api.example.test/v3",
        "https://api.example.test?a",
        "https://a@api.example.test",
        "https://API.example.test",
        "https://api.example.test:443",
        "file:///a",
    ] {
        assert_eq!(new(origin), Err(SetupError::Origin), "{origin}");
    }
}

#[test]
fn the_real_client_sends_nothing_without_encryption() {
    let server = answering(Register, Register.success());
    let mut client = client(&server);
    client.api = Api::new(&server.base).unwrap();
    assert_eq!(Register.run(&mut client), Register.refused(None));
    assert!(server.requests().is_empty());

    // The server does not speak TLS, so no request reaches it.
    client.api = Api::new(&server.base.replace("http:", "https:")).unwrap();
    assert_eq!(Register.run(&mut client), Register.refused(None));
    assert!(server.requests().is_empty());
}

#[test]
fn a_redirect_is_not_followed() {
    for operation in ALL {
        for status in [301, 302, 303, 307, 308] {
            let target = answering(operation, operation.success());
            let (_, path) = operation.request();
            let location = format!("{}{path}", target.base);
            let reply = Reply::empty(status).header("location", &location);
            let server = answering(operation, reply);
            assert_eq!(operation.run(&mut client(&server)), operation.refused(None));
            assert!(target.requests().is_empty(), "{operation:?} {status}");
        }
    }
}

/// The proxy variables are read when a client is created, so this needs a
/// process of its own.
#[test]
fn proxy_variables_are_ignored() {
    let mut test = std::process::Command::new(std::env::current_exe().unwrap());
    test.args([
        "--exact",
        "tests::each_operation_sends_the_documented_request",
    ]);
    for name in ["NO_PROXY", "no_proxy"] {
        test.env_remove(name);
    }
    // Nothing listens there.
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "all_proxy",
    ] {
        test.env(name, "http://127.0.0.1:1");
    }
    let output = test.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

#[test]
fn a_slow_body_ends_at_the_limit() {
    let server = Server::new(|_| Reply::json(200, repository()).slow(Duration::from_millis(50)));
    let api = Api::loopback(&server.base);
    let credential = Secret::new(credential()).unwrap();
    let start = Instant::now();
    let result = api.send(Call {
        method: Method::GET,
        path: REPOSITORY.into(),
        body: None,
        expected: 200,
        limit: MAX_ANSWER,
        time: Duration::from_millis(500),
        credential: &credential,
    });
    assert_eq!(result, Err(Cause::Unknown.into()));
    // The whole body takes more than three seconds.
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn no_result_repeats_the_credential_or_an_answer() {
    let marker = "b".repeat(24);
    for operation in ALL {
        for status in [200, 201, 204, 301, 401, 403, 404, 409, 422, 500] {
            let text = format!("{} {marker} synthetic/private", credential());
            let body = json!({ "message": text, "id": text, "name": text });
            let server = answering(operation, Reply::json(status, body));
            let result = operation.run(&mut client(&server));
            for hidden in [&*credential(), &*marker, "synthetic"] {
                assert!(!result.contains(hidden), "{operation:?} {status}");
            }
        }
    }
}

// The supervisor with this client.

/// What the synthetic GitHub knows.
#[derive(Default)]
struct Facts {
    /// Name, labels and whether a job runs.
    runners: BTreeMap<u64, (String, Set<String>, bool)>,
    registrations: u64,
    /// Answer a registration with this status. The runner exists or not.
    register: Option<(u16, bool)>,
    /// Answer a removal with this status and change nothing.
    remove: Option<u16>,
    /// The name belongs to another repository.
    renamed: bool,
}

#[derive(Clone)]
struct Machine {
    facts: Arc<Mutex<Facts>>,
    now: Rc<Cell<Duration>>,
    record: Rc<RefCell<Record>>,
    /// The launcher got a configuration.
    running: Rc<Cell<bool>>,
}

impl Machine {
    fn facts<T>(&self, use_facts: impl FnOnce(&mut Facts) -> T) -> T {
        use_facts(&mut self.facts.lock().unwrap())
    }
}

/// The launcher's standard input.
struct Input(Rc<Cell<bool>>);

impl std::io::Write for Input {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        assert_eq!(bytes, jit().as_bytes());
        self.0.set(true);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl WorkerHost for Machine {
    type Input = Input;

    fn start(&mut self, _: &Work, _: &Eligible<'_>) -> Result<(WorkerId, Input), StartError> {
        self.running.set(false);
        let input = Input(self.running.clone());
        Ok((WorkerId::new("boot-1:1").unwrap(), input))
    }

    /// A worker needs its configuration and ends with its registration.
    fn probe(&mut self, _: u64, _: Option<&WorkerId>) -> Liveness {
        if self.running.get() && self.facts(|facts| !facts.runners.is_empty()) {
            Liveness::Alive
        } else {
            Liveness::Gone
        }
    }

    fn clean(&mut self, _: u64) -> Result<(), CleanFailed> {
        self.running.set(false);
        Ok(())
    }
}

impl Store for Machine {
    type Error = ();

    fn record(&self) -> Record {
        self.record.borrow().clone()
    }

    fn save(&mut self, record: &Record) -> Result<(), ()> {
        *self.record.borrow_mut() = record.clone();
        Ok(())
    }
}

impl Clock for Machine {
    fn now(&self) -> Duration {
        self.now.get()
    }
}

struct Rig {
    machine: Machine,
    service: Option<Service<GitHub<Keys>, Machine, Machine, Machine>>,
    _server: Server,
    lock: std::path::PathBuf,
}

impl Rig {
    fn new(test: &str) -> Self {
        let facts = Arc::new(Mutex::new(Facts::default()));
        let machine = Machine {
            facts: facts.clone(),
            now: Rc::default(),
            record: Rc::new(RefCell::new(Record::first("slot-a", profile()).unwrap())),
            running: Rc::default(),
        };
        let server = Server::new(move |request| github(&mut facts.lock().unwrap(), request));
        let name = format!("runnerlanes-github-{test}-{}.lock", std::process::id());
        let lock = std::env::temp_dir().join(name);
        let ports = Ports {
            registrar: client(&server),
            host: machine.clone(),
            store: machine.clone(),
            clock: machine.clone(),
        };
        let service = Service::new(SupervisorLock::acquire(&lock).unwrap(), policy(), ports);
        let mut rig = Self {
            machine,
            service: Some(service),
            _server: server,
            lock,
        };
        rig.command(Command::Resume);
        rig
    }

    fn command(&mut self, command: Command) {
        self.service.as_mut().unwrap().command(command).unwrap();
    }

    fn turn(&mut self) {
        if let Turn::Wait(time) = self.service.as_mut().unwrap().turn().unwrap() {
            self.machine.now.set(self.machine.now.get() + time);
        }
    }

    fn state(&self) -> State {
        self.service.as_ref().unwrap().status().state
    }

    fn until(&mut self, state: State) {
        for _ in 0..200 {
            if self.state() == state {
                return;
            }
            self.turn();
        }
        panic!("{state:?}: {:?}", self.service.as_ref().unwrap().status());
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.service = None;
        let _ = std::fs::remove_file(&self.lock);
    }
}

/// A small GitHub that remembers its runners.
fn github(facts: &mut Facts, request: &Request) -> Reply {
    let id = if facts.renamed { 8 } else { ID };
    let path = request.path.strip_prefix(REPOSITORY).unwrap();
    let path = path.split('?').next().unwrap();
    let parts: Vec<&str> = path.split('/').skip(3).collect();
    let show = |(id, (name, labels, busy)): (&u64, &(String, Set<String>, bool))| {
        json!({
            "id": id, "name": name, "status": "online", "busy": busy,
            "labels": labels.iter().map(|name| json!({ "name": name })).collect::<Vec<_>>(),
        })
    };
    if path.is_empty() {
        return Reply::json(
            200,
            json!({ "id": id, "private": true, "visibility": "private" }),
        );
    }
    if facts.renamed {
        // The other repository has no runner.
        return match parts[..] {
            [] => Reply::json(200, json!({ "total_count": 0, "runners": [] })),
            _ => Reply::empty(404),
        };
    }
    match (&*request.method, &parts[..]) {
        ("GET", []) => {
            let runners: Vec<Value> = facts.runners.iter().map(show).collect();
            Reply::json(
                200,
                json!({ "total_count": runners.len(), "runners": runners }),
            )
        }
        ("POST", ["generate-jitconfig"]) => {
            assert!(facts.runners.is_empty(), "a second registration");
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let name = body["name"].as_str().unwrap().to_owned();
            let label = body["labels"][0].as_str().unwrap().to_owned();
            facts.registrations += 1;
            let id = 20 + facts.registrations;
            let refusal = facts.register;
            if refusal.is_none_or(|(_, exists)| exists) {
                let runner = (name.clone(), Set::from([label]), false);
                facts.runners.insert(id, runner);
            }
            match refusal {
                Some((status, _)) => Reply::empty(status),
                None => Reply::json(
                    201,
                    json!({ "runner": { "id": id, "name": name }, "encoded_jit_config": jit() }),
                ),
            }
        }
        (method, [id, rest @ ..]) => {
            let id: u64 = id.parse().unwrap();
            if method == "DELETE" && rest.is_empty() {
                if let Some(status) = facts.remove {
                    return Reply::empty(status);
                }
                let known = facts.runners.remove(&id).is_some();
                return Reply::empty(if known { 204 } else { 404 });
            }
            let Some(runner) = facts.runners.get_mut(&id) else {
                return Reply::empty(404);
            };
            match (method, rest) {
                ("GET", []) => Reply::json(200, show((&id, runner))),
                ("POST", ["labels"]) => {
                    let body: Value = serde_json::from_slice(&request.body).unwrap();
                    runner.1.insert(body["labels"][0].as_str().unwrap().into());
                    Reply::json(200, json!({}))
                }
                ("DELETE", ["labels", label]) => {
                    let known = runner.1.remove(*label);
                    Reply::empty(if known { 200 } else { 404 })
                }
                _ => panic!("unexpected request"),
            }
        }
        _ => panic!("unexpected request"),
    }
}

#[test]
fn the_supervisor_runs_a_slot_through_this_client() {
    let mut rig = Rig::new("cycle");
    rig.until(State::Accepting);
    rig.machine.facts(|facts| {
        let (name, labels, _) = &facts.runners[&21];
        assert_eq!(name, RUNNER_NAME);
        assert_eq!(*labels, Set::from(["pc-win".into(), OPEN.into()]));
    });
    rig.command(Command::Pause);
    rig.until(State::Paused);
    assert!(rig.machine.facts(|facts| facts.runners.is_empty()));
    rig.command(Command::Resume);
    rig.until(State::Accepting);
    assert_eq!(rig.machine.facts(|facts| facts.registrations), 2);
}

#[test]
fn no_refusal_leads_to_a_second_runner() {
    for status in [404, 409, 422, 500] {
        // GitHub refused, although a runner with the name exists. Nothing got its
        // configuration. The next listing shows it and blocks the slot.
        let mut rig = Rig::new("exists");
        rig.machine
            .facts(|facts| facts.register = Some((status, true)));
        for _ in 0..100 {
            rig.turn();
        }
        let service = rig.service.as_ref().unwrap();
        let reason = service.status().reason;
        if status == 500 {
            assert!(service.status().occupied);
            assert_eq!(reason, Some(Reason::UnconfirmedRegistration));
        } else {
            assert_eq!(rig.state(), State::Blocked);
            assert_eq!(reason, Some(Reason::UnknownRegistration));
        }
        assert_eq!(rig.machine.facts(|facts| facts.registrations), 1);

        // GitHub refused and created nothing. The next attempt has a new name.
        let mut rig = Rig::new("refused");
        rig.machine
            .facts(|facts| facts.register = Some((status, false)));
        while rig.machine.facts(|facts| facts.registrations) == 0 {
            rig.turn();
        }
        rig.machine.facts(|facts| facts.register = None);
        rig.until(State::Accepting);
        let name = rig.machine.facts(|facts| facts.runners[&22].0.clone());
        assert_eq!(name, "rl-slot-a-2");
    }

    // The slot stays occupied while the runner exists.
    for status in [204, 403, 404, 409, 422, 500] {
        let mut rig = Rig::new("kept");
        rig.until(State::Accepting);
        rig.machine.facts(|facts| facts.remove = Some(status));
        rig.command(Command::Pause);
        for _ in 0..100 {
            rig.turn();
        }
        assert!(rig.service.as_ref().unwrap().status().occupied, "{status}");
        rig.machine.facts(|facts| facts.remove = None);
        rig.until(State::Paused);
    }
}

#[test]
fn a_reused_name_does_not_return_the_slot() {
    let mut rig = Rig::new("renamed");
    rig.until(State::Accepting);
    rig.machine.facts(|facts| facts.renamed = true);
    rig.command(Command::Pause);
    for _ in 0..100 {
        rig.turn();
    }
    // Even after the worker ended, the listing is not the recorded one.
    rig.machine.running.set(false);
    for _ in 0..100 {
        rig.turn();
    }
    assert_eq!(rig.state(), State::Retiring);
    assert!(rig.service.as_ref().unwrap().status().occupied);
    rig.machine.facts(|facts| facts.renamed = false);
    rig.until(State::Paused);
    assert!(rig.machine.facts(|facts| facts.runners.is_empty()));
}
