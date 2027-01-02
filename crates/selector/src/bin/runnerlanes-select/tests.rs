//! Checks that need no tools. The Linux module runs the real `curl` and `jq`
//! against a synthetic API on this machine.

use super::*;
use crate::api::{age, http_date, is_plain, Status};
use std::time::{SystemTime, UNIX_EPOCH};

const CONFIG: &str = "wait 40
repository 7 domain-a
candidate pc-windows windows-x64 , 7 pc pc-win open
fallback hosted-windows windows-x64 ,
fallback hosted-linux linux-x64 ,gpu,docker
check windows windows-x64 , ,pc-windows hosted-windows 5
check linux linux-x64 ,docker , hosted-linux 0
runs_on pc-windows ,Self-Hosted,PC-win,open,extra
runs_on hosted-windows ,windows-2025
runs_on hosted-linux ,ubuntu-24.04
end
";

fn open(text: &str) -> Result<(), String> {
    Config::parse(text)?.open(|_, _| ())
}

#[test]
fn a_configuration_must_agree_with_itself() {
    assert_eq!(open(CONFIG), Ok(()));
    for (from, to, place) in [
        // The labels of a route must lead to the runner that was chosen.
        (
            ",Self-Hosted,PC-win,open,extra",
            ",PC-win,open",
            "runs_on[0]",
        ),
        (
            ",Self-Hosted,PC-win,open,extra",
            ",self-hosted,open",
            "runs_on[0]",
        ),
        (
            ",Self-Hosted,PC-win,open,extra",
            ",self-hosted,PC-win",
            "runs_on[0]",
        ),
        // A hosted route must not.
        (",windows-2025", ",Self-hosted", "runs_on[1]"),
        (",windows-2025", ",windows-2025,PC-WIN", "runs_on[1]"),
        (",windows-2025", ",OPEN", "runs_on[1]"),
        // A local runner also takes jobs that ask for its other labels only.
        (",windows-2025", ",windows,X64", "runs_on[1]"),
        (",windows-2025", ",Extra", "runs_on[1]"),
        ("runs_on hosted-linux ,ubuntu-24.04\n", "", "runs_on"),
        // This name would pass as a fallback and still serve the candidate.
        (
            "runs_on pc-windows ,Self-Hosted,PC-win,open,extra",
            "runs_on PC-windows ,windows-2025",
            "runs_on[0]",
        ),
        (
            "fallback hosted-windows",
            "candidate pc-linux linux-x64 , 7 pc PC-win open\nfallback hosted-windows",
            "candidates[1].purpose",
        ),
        ("runs_on hosted-linux", "runs_on other", "runs_on[2]"),
        (
            "runs_on hosted-linux",
            "runs_on HOSTED-windows",
            "runs_on[2]",
        ),
        // Lookups in an expression ignore case.
        ("check linux", "check WINDOWS", "checks[1]"),
        (
            "candidate pc-windows",
            "candidate Hosted-Linux",
            "candidates and fallbacks share an ID",
        ),
        (", 7 pc ", ", 8 pc ", "candidates[0].repository"),
        (
            "candidate pc-windows windows-x64",
            "candidate pc-windows windows",
            "candidates[0]",
        ),
        (
            "check linux linux-x64",
            "check linux linux-arm",
            "checks[1]",
        ),
        ("hosted-linux 0", "hosted-linux 256", "checks[1]"),
        ("wait 40\n", "invalid checks[3]\n", "checks[3]"),
        ("end\n", "", "config"),
        ("wait 40", "wait 61", "InvalidLocalWait"),
        (
            "repository 7 domain-a",
            "repository 7 Domain",
            "repositories: InvalidTrustDomain",
        ),
        (
            "pc-win open",
            "pc-win pc-win",
            "InvalidBinding { binding: 0 }",
        ),
    ] {
        assert!(CONFIG.contains(from), "{from}");
        let text = CONFIG.replacen(from, to, 1);
        // Problems with a position in the library's own lists keep its name.
        assert_eq!(open(&text), Err(place.to_owned()), "{to}");
    }
}

#[test]
fn a_response_is_never_taken_for_newer_than_it_is() {
    let date = http_date("Sun, 06 Nov 1994 08:49:37 GMT");
    assert_eq!(date, Some(784_111_777));
    assert_eq!(
        http_date("Thu, 29 Feb 2024 23:59:59 GMT"),
        Some(1_709_251_199)
    );
    assert_eq!(http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
    for text in [
        "",
        "Sun, 06 Nov 1994 08:49:37 UTC",
        "Sunday, 06-Nov-94 08:49:37 GMT",
        "Sun, 6 Nov 1994 08:49:37 GMT",
        "Sun, 00 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 1994 24:49:37 GMT",
        "Sun, 06 Nov +994 08:49:37 GMT",
        "Sun, 06 Nov 1994 08:49:37 GMT extra",
    ] {
        assert_eq!(http_date(text), None, "{text}");
    }
    let at = |ms| UNIX_EPOCH + Duration::from_millis(ms);
    let ms = |value| Some(Duration::from_millis(value));
    assert_eq!(age(100, at(100_000)), ms(0));
    assert_eq!(age(100, at(107_250)), ms(7_250));
    assert_eq!(age(100, at(99_999)), ms(1_000));
    assert_eq!(age(100, at(99_000)), ms(1_000));
    assert_eq!(age(100, at(98_999)), None);
    assert_eq!(age(0, UNIX_EPOCH - Duration::from_secs(1)), None);
    assert!(age(0, SystemTime::now()).is_some());
}

#[test]
fn a_limit_is_told_from_a_missing_permission() {
    let limited = |text| Status::parse(text).map(|status| status.rate_limited);
    assert_eq!(limited("403\n\n60\n\n"), Some(true));
    assert_eq!(limited("403\n\n\n0\n"), Some(true));
    assert_eq!(limited("403\n\n\n17\n"), Some(false));
    assert_eq!(limited("403\n\n\n\n"), Some(false));
    assert_eq!(limited("\n\n\n\n"), None);
    assert_eq!(limited("200"), None);
}

#[test]
fn tokens_of_any_shape_pass_unless_they_could_end_the_quotes() {
    let long = format!(
        "ghs_1_{}.{}-_{}",
        "a".repeat(900),
        "b".repeat(900),
        "c".repeat(90)
    );
    for token in ["github_pat_aaaa", &long, "a+b/c=~"] {
        assert!(is_plain(token));
    }
    for token in ["a\"b", "a\\b", "a b", "a\nurl", "a\tb", "a\u{7f}", "é"] {
        assert!(!is_plain(token), "{token:?}");
    }
}

#[test]
fn only_plain_names_become_part_of_a_url() {
    assert!(RunId::new("some-owner/a.repo_1", "12", "1").is_some());
    for (name, id, attempt) in [
        ("owner", "1", "1"),
        ("owner/..", "1", "1"),
        ("owner/", "1", "1"),
        ("owner/a/b", "1", "1"),
        ("owner/a?b", "1", "1"),
        ("owner/a\"b", "1", "1"),
        ("owner/a", "1/2", "1"),
        ("owner/a", "", "1"),
        ("owner/a", "1", "x"),
    ] {
        assert!(RunId::new(name, id, attempt).is_none(), "{name} {id}");
    }
}

#[test]
fn a_page_needs_its_last_line() {
    let text = "total 2\nrunner 1 Windows online false ,+X64,-pc-win\nrunner 2 Linux offline true ,\nend\n";
    let listing = Listing::parse(text).unwrap();
    let runners = listing.runners();
    assert_eq!((listing.total, runners.len()), (2, 2));
    let [x64, purpose] = runners[0].labels else {
        panic!("two labels");
    };
    assert_eq!((x64.name, x64.read_only), ("X64", true));
    assert_eq!((purpose.name, purpose.read_only), ("pc-win", false));
    assert!(runners[1].busy && runners[1].labels.is_empty());
    assert!(Listing::parse(text.strip_suffix("end\n").unwrap()).is_none());
    assert!(Listing::parse("end\n").is_none());
}

#[test]
fn facts_survive_the_way_to_the_next_step() {
    let known = Facts::from_event("pull_request", "7 private 7 User\n").unwrap();
    let complete = Facts {
        actor: Some("User".to_owned()),
        clock: true,
        ..known.clone()
    };
    let started = Duration::from_millis(1_234);
    for facts in [known, complete] {
        assert!(Facts::load(&facts.save(started)) == Some((started, facts)));
    }
    assert!(Facts::load("").is_none());

    // A push has no pull request, and a deleted fork has no repository.
    let push = Facts::from_event("push", "7 private 9 Bot").unwrap();
    assert_eq!((push.head_repository, push.author), (None, None));
    let gone = Facts::from_event("pull_request", "7 private ? User").unwrap();
    assert_eq!(gone.head_repository, None);
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    const CONFIG: &str = r#"{"version":1,
        "repositories":[{"id":7,"trust_domain":"domain-a"}],
        "candidates":[{"id":"pc-windows","target":"windows-x64","repository":7,
            "machine":"pc","purpose":"pc-win","acceptance":"open"}],
        "fallbacks":[{"id":"hosted-windows","target":"windows-x64"}],
        "checks":[{"id":"windows","target":"windows-x64","candidates":["pc-windows"],
            "fallback":"hosted-windows","priority":1}],
        "runs_on":{"pc-windows":["self-hosted","pc-win","open"],
            "hosted-windows":"windows-2025"}}"#;
    const EVENT: &str = r#"{"repository":{"id":7,"visibility":"private"},
        "pull_request":{"head":{"repo":{"id":7}},"user":{"type":"User"}}}"#;

    struct Server {
        process: Child,
        directory: PathBuf,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    /// The two steps of the workflow against one scenario.
    struct Batch {
        server: Server,
        variables: HashMap<&'static str, String>,
        redirect: String,
    }

    struct Seen {
        result: Result<String, String>,
        /// Whether the second step ran.
        admitted: bool,
        requests: Vec<String>,
        took: Duration,
    }

    impl Batch {
        fn new(scenario: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("runnerlanes-select-{}-{number}", std::process::id());
            let token = |letter: &str| format!("{}-{name}", letter.repeat(8));
            let (job, management) = (token("j"), token("m"));
            let directory = std::env::temp_dir().join(&name);
            fs::create_dir(&directory).unwrap();
            let script = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src/bin/runnerlanes-select/mock_api.py");
            let mut process = Command::new("python3")
                .arg(script)
                .arg(&directory)
                .arg(scenario)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut port = String::new();
            BufReader::new(process.stdout.take().unwrap())
                .read_line(&mut port)
                .unwrap();
            let path = |name: &str| directory.join(name).to_str().unwrap().to_owned();
            fs::write(path("event.json"), EVENT).unwrap();
            let redirect = format!(
                "connect-to = \"api.github.com:443:127.0.0.1:{}\"\ncacert = \"{}\"\n",
                port.trim(),
                path("ca.pem")
            );
            let variables = HashMap::from([
                ("CONFIG", CONFIG.replace('\n', " ")),
                ("MODE", "auto".to_owned()),
                ("GITHUB_API_URL", "https://api.github.com".to_owned()),
                ("GITHUB_EVENT_NAME", "pull_request".to_owned()),
                ("GITHUB_EVENT_PATH", path("event.json")),
                ("GITHUB_REPOSITORY", "synthetic/private".to_owned()),
                ("GITHUB_RUN_ID", "11".to_owned()),
                ("GITHUB_RUN_ATTEMPT", "1".to_owned()),
                ("GITHUB_TOKEN", job),
                ("RUNNER_TEMP", path("")),
                ("GITHUB_OUTPUT", path("output")),
                ("GITHUB_STEP_SUMMARY", path("summary")),
                ("INVENTORY_TOKEN", management),
            ]);
            Self {
                server: Server { process, directory },
                variables,
                redirect,
            }
        }

        fn with(mut self, name: &'static str, value: &str) -> Self {
            self.variables.insert(name, value.to_owned());
            self
        }

        fn event(self, text: &str) -> Self {
            fs::write(self.server.directory.join("event.json"), text).unwrap();
            self
        }

        fn step(&self, step: Step) -> io::Result<()> {
            let variable = |name: &str| {
                // Only the second step is given the inventory token.
                assert!(name != "INVENTORY_TOKEN" || step == Step::List);
                self.variables.get(name).cloned()
            };
            let host = Host {
                variable: &variable,
                clock: &uptime,
                tools: Tools {
                    curl: "/usr/bin/curl",
                    jq: "/usr/bin/jq",
                    redirect: self.redirect.clone(),
                },
            };
            host.report(host.decide(step)?)
        }

        fn run(self) -> Seen {
            let read = |name: &str| {
                fs::read_to_string(self.server.directory.join(name)).unwrap_or_default()
            };
            let started = Instant::now();
            self.step(Step::Admit).unwrap();
            let admitted = read("output") == "admitted=true\n";
            if admitted {
                fs::write(self.server.directory.join("output"), "").unwrap();
                self.step(Step::List).unwrap();
            }
            let took = started.elapsed();
            let output = read("output");
            for letter in ["jjjjjjjj", "mmmmmmmm"] {
                for name in ["output", "summary", "runnerlanes-facts"] {
                    assert!(!read(name).contains(letter));
                }
            }
            let line = output.strip_suffix('\n').unwrap();
            assert!(!line.contains('\n'));
            Seen {
                admitted,
                result: match line.split_once('=').unwrap() {
                    ("routes", json) => Ok(json.to_owned()),
                    ("failure", code) => Err(code.to_owned()),
                    other => panic!("{other:?}"),
                },
                requests: read("requests").lines().map(str::to_owned).collect(),
                took,
            }
        }
    }

    fn hosted(reason: &str) -> Result<String, String> {
        Ok(format!(
            r#"{{"windows":{{"kind":"hosted","id":"hosted-windows","reason":"{reason}"}}}}"#
        ))
    }

    fn local() -> Result<String, String> {
        Ok(r#"{"windows":{"kind":"local","id":"pc-windows","reason":"assigned"}}"#.to_owned())
    }

    const LOOKUPS: [&str; 2] = [
        "job api.github.com /repos/synthetic/private",
        "job api.github.com /repos/synthetic/private/actions/runs/11",
    ];

    fn page(number: usize) -> String {
        format!("management api.github.com /repos/synthetic/private/actions/runners?per_page=100&page={number}")
    }

    #[test]
    #[ignore = "needs curl, jq, openssl and python3"]
    fn an_admitted_request_reads_every_page_with_its_own_token() {
        for (scenario, pages) in [("one", 1), ("pages", 2)] {
            let mut seen = Batch::new(scenario).run();
            assert_eq!(seen.result, local(), "{scenario}");
            // The two lookups run at the same time. No line ends in LEAKED.
            seen.requests[..2].sort();
            assert_eq!(seen.requests[..2], LOOKUPS);
            let pages: Vec<_> = (1..=pages).map(page).collect();
            assert_eq!(seen.requests[2..], pages);
        }
        let seen = Batch::new("one").with("MODE", "local_only").run();
        assert_eq!(seen.result, local());
    }

    #[test]
    #[ignore = "needs curl, jq, openssl and python3"]
    fn an_unusable_listing_leads_to_hosted_in_time() {
        for (scenario, reason) in [
            ("redirect", "malformed"),
            ("slow", "timed_out"),
            // Every request but the last is just fast enough.
            ("slow_end", "timed_out"),
            ("too_large", "malformed"),
            ("endless", "malformed"),
            ("cut", "unavailable"),
            ("not_json", "malformed"),
            ("wrong_type", "malformed"),
            ("missing_page", "incomplete"),
            ("expired", "access_denied"),
            ("forbidden", "access_denied"),
            ("limited", "rate_limited"),
            ("exhausted", "rate_limited"),
            ("broken", "unavailable"),
            ("old", "stale"),
            ("slow_clock", "stale"),
        ] {
            let seen = Batch::new(scenario).run();
            assert_eq!(seen.result, hosted(reason), "{scenario}");
            let pages = match scenario {
                "missing_page" | "slow_end" => 2,
                _ => 1,
            };
            assert_eq!(seen.requests.len(), 2 + pages, "{scenario}");
            assert!(
                seen.took < AUTO_BUDGET + Duration::from_millis(250),
                "{scenario} {:?}",
                seen.took
            );
            let seen = Batch::new(scenario).with("MODE", "local_only").run();
            assert_eq!(seen.result, Err(reason.to_owned()), "{scenario}");
        }
        // Labels with spaces, commas or line breaks match nothing.
        let seen = Batch::new("hostile_text").run();
        assert_eq!(seen.result, hosted("not_accepting"));
    }

    #[test]
    #[ignore = "needs curl, jq, openssl and python3"]
    fn a_refused_request_never_uses_the_inventory_token() {
        let public = EVENT.replace("private", "public");
        let fork = EVENT.replace(r#""repo":{"id":7}"#, r#""repo":{"id":9}"#);
        let bot = EVENT.replace("User", "Bot");
        let cases = [
            // The event alone settles these, so nothing is looked up.
            (Batch::new("one").event(&public), "not_private", 0),
            (Batch::new("one").event(&fork), "foreign_head", 0),
            (Batch::new("one").event(&bot), "automation", 0),
            (Batch::new("one").event("{}"), "repository_not_allowed", 0),
            (
                Batch::new("one").with("GITHUB_EVENT_NAME", "schedule"),
                "event_not_allowed",
                0,
            ),
            (
                Batch::new("one").with("GITHUB_API_URL", "https://other.test"),
                "endpoint_not_allowed",
                0,
            ),
            (
                Batch::new("one").with("MODE", "hosted_only"),
                "hosted_only",
                0,
            ),
            // These need the current state.
            (Batch::new("now_public"), "not_private", 2),
            (Batch::new("bot_rerun"), "automation", 2),
            (Batch::new("other_run"), "repository_not_allowed", 2),
            (Batch::new("reused_name"), "repository_not_allowed", 2),
            (Batch::new("other_event"), "event_not_allowed", 2),
            (Batch::new("other_head"), "foreign_head", 2),
            (Batch::new("other_attempt"), "unknown_actor", 2),
            (Batch::new("lookup_denied"), "access_denied", 2),
            (
                Batch::new("one").with("GITHUB_TOKEN", ""),
                "access_denied",
                0,
            ),
        ];
        for (batch, reason, lookups) in cases {
            let seen = batch.run();
            assert_eq!(seen.result, hosted(reason));
            assert_eq!(seen.requests.len(), lookups, "{reason}");
            assert!(!seen.admitted, "{reason}");
        }
        let batch = Batch::new("bot_rerun").with("MODE", "local_only");
        assert_eq!(batch.run().result, Err("automation".to_owned()));
    }

    #[test]
    #[ignore = "needs curl, jq, openssl and python3"]
    fn a_missing_or_unusable_inventory_token_is_reported_as_denied() {
        for token in ["", "short", "mmmmmmmm\"\nurl = \"https://other.test"] {
            let seen = Batch::new("one").with("INVENTORY_TOKEN", token).run();
            assert_eq!(seen.result, hosted("access_denied"));
            assert_eq!(seen.requests.len(), 2);
        }
    }

    #[test]
    #[ignore = "needs curl, jq, openssl and python3"]
    fn a_wrong_mode_or_configuration_fails_without_a_request() {
        let config = CONFIG.replace('\n', " ");
        let changed = |from: &str, to: &str| {
            assert!(config.contains(from), "{from}");
            config.replacen(from, to, 1)
        };
        let cases = [
            String::new(),
            "{".to_owned(),
            "[]".to_owned(),
            format!("{config}{config}"),
            CONFIG.to_owned(),
            changed(r#""version":1"#, r#""version":2"#),
            changed(r#""version":1"#, r#""version":1,"extra":1"#),
            changed(r#""priority":1"#, r#""priority":1.5"#),
            changed(r#""priority":1"#, r#""priority":256"#),
            changed(r#""priority":1"#, r#""capabilities":false"#),
            changed(r#""priority":1"#, r#""prio":1"#),
            changed(r#""machine":"pc","#, ""),
            changed(r#""machine":"pc""#, r#""machine":"p c""#),
            changed(r#""machine":"pc""#, r#""machine":"pc\n""#),
            changed(r#""repository":7"#, r#""repository":"7""#),
            changed(r#""windows-2025""#, r#"["windows-2025","self-hosted"]"#),
            changed(r#""windows-2025""#, "[]"),
        ];
        for config in cases {
            for mode in ["auto", "hosted_only"] {
                let seen = Batch::new("one")
                    .with("CONFIG", &config)
                    .with("MODE", mode)
                    .run();
                assert_eq!(seen.result, Err("invalid_config".to_owned()), "{config}");
                assert!(seen.requests.is_empty());
            }
        }
        for mode in ["", "AUTO", "fast"] {
            let seen = Batch::new("one").with("MODE", mode).run();
            assert_eq!(seen.result, Err("unknown_mode".to_owned()));
            assert!(seen.requests.is_empty());
        }
    }

    #[test]
    #[ignore = "needs curl, jq, openssl and python3"]
    fn the_configuration_in_the_guide_is_valid() {
        let guide = include_str!("../../../../../docs/selector.md");
        let (_, example) = guide.split_once("```json\n").unwrap();
        let (example, _) = example.split_once("```").unwrap();
        let config = example.replace('\n', " ");
        let seen = Batch::new("one").with("CONFIG", &config).run();
        let routes = seen.result.unwrap();
        assert!(routes.contains(r#""id":"hosted-linux","reason":"not_accepting""#));
        assert!(seen.admitted);
    }

    #[test]
    #[ignore = "needs curl, jq, openssl and python3"]
    fn a_tool_that_cannot_run_gives_no_result() {
        let mut batch = Batch::new("one");
        batch.variables.remove("GITHUB_EVENT_PATH");
        assert!(batch.step(Step::Admit).is_err());
        assert!(!batch.server.directory.join("output").exists());
    }

    #[test]
    fn a_tool_is_stopped_at_its_limits() {
        let started = Instant::now();
        let second = Duration::from_secs(1);
        let run = |script: &str, limit| {
            process::run(
                Command::new("/bin/sh").args(["-c", script]),
                b"in",
                4,
                limit,
            )
            .unwrap()
        };
        assert!(run("exec /bin/sleep 20", second / 10).is_none());
        // The output ends, but the tool does not.
        assert!(run("exec >&-; exec /bin/sleep 20", second / 10).is_none());
        assert!(started.elapsed() < second * 10);
        let bare = process::run(&mut Command::new("/usr/bin/env"), b"", 4, second * 10);
        assert!(bare.unwrap().unwrap().stdout.is_empty());
        let done = run("echo 123456", second * 10).unwrap();
        assert!(done.overflow && done.stdout == b"1234");
        let done = run("read x; printf $x; exit 3", second * 10).unwrap();
        assert!(!done.overflow && done.stdout == b"in" && done.code == Some(3));
    }
}
