//! The action that compares what ran with what had to run.

mod common;

use common::*;
use runnerlanes_planner::CheckRoute;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn action(file: &str) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.join(".github/actions/require").join(file)
}

/// The values of the step's environment. The configuration has the check
/// `linux` and the split `tests` with two parts.
#[derive(Clone, Copy)]
struct Given<'a> {
    mode: &'a str,
    checks: &'a str,
    hosted: &'a str,
    unneeded: &'a str,
    selection: &'a str,
    jobs: &'a str,
}

const ROUTES: &str = r#"{"result":"success","outputs":{"routes":"{\"linux\":{},\"t-1\":{},\"t-2\":{}}","failure":""}}"#;
const NOTHING: &str = r#"{"result":"failure","outputs":{}}"#;
const LINUX_OK: &str = r#""linux":{"result":"success","outputs":{}}"#;
const LINT_OK: &str = r#""lint":{"result":"success","outputs":{}}"#;
const TESTS_OK: &str = r#""tests":{"result":"success","outputs":{"t-1":"2","t-2":"2"}}"#;
const GIVEN: Given = Given {
    mode: "auto",
    checks: "linux t-1 t-2",
    hosted: "lint",
    unneeded: "",
    selection: ROUTES,
    jobs: "",
};

impl Given<'_> {
    fn environment(&self) -> [(&'static str, String); 6] {
        let needs = format!("{{\"select\":{},{}}}", self.selection, self.jobs);
        self.environment_with(needs)
    }

    fn environment_with(&self, needs: String) -> [(&'static str, String); 6] {
        [
            ("NEEDS", needs),
            ("MODE", self.mode.to_owned()),
            ("CHECKS", self.checks.to_owned()),
            ("HOSTED", self.hosted.to_owned()),
            ("UNNEEDED", self.unneeded.to_owned()),
            ("SELECT", "select".to_owned()),
        ]
    }

    fn verdict(&self) -> Vec<String> {
        verdict(self.environment())
    }
}

fn verdict(environment: [(&str, String); 6]) -> Vec<String> {
    let output = Command::new("jq")
        .args(["--null-input", "--raw-output", "--from-file"])
        .arg(action("require.jq"))
        .envs(environment)
        .output()
        .unwrap();
    let errors = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{errors}");
    let text = String::from_utf8(output.stdout).unwrap();
    text.lines().map(str::to_owned).collect()
}

/// The result with other jobs. Every job that is not named here succeeded.
fn with(given: Given, changed: &[&str]) -> Vec<String> {
    let name = |job: &str| job.split(':').next().unwrap().to_owned();
    let usual = [LINT_OK, LINUX_OK, TESTS_OK];
    let kept = usual
        .iter()
        .filter(|job| !changed.iter().any(|other| name(other) == name(job)));
    let jobs: Vec<&str> = kept.chain(changed).copied().collect();
    Given {
        jobs: &jobs.join(","),
        ..given
    }
    .verdict()
}

const PASSED: [&str; 1] = ["passed"];

#[test]
#[ignore = "needs jq"]
fn the_selection_decides_first() {
    let failed = r#"{"result":"success","outputs":{"routes":"","failure":"unknown_mode"}}"#;
    let both = r#"{"result":"success","outputs":{"routes":"{\"linux\":{},\"t-1\":{},\"t-2\":{}}","failure":"stale"}}"#;
    for mode in ["auto", "local_only", "hosted_only"] {
        let given = Given { mode, ..GIVEN };
        assert_eq!(with(given, &[]), PASSED, "{mode}");
        for (selection, problem) in [
            (failed, "select: failed with unknown_mode"),
            (both, "select: failed with stale"),
        ] {
            let given = Given { selection, ..given };
            assert_eq!(with(given, &[]), [problem], "{mode}");
        }
    }
    // Only automatic mode may continue without a result. Case matters here.
    for (mode, verdict) in [
        ("auto", "passed"),
        ("AUTO", "select: ended without a result"),
        ("local_only", "select: ended without a result"),
        ("hosted_only", "select: ended without a result"),
        ("", "select: ended without a result"),
    ] {
        for selection in [
            NOTHING,
            r#"{"result":"cancelled"}"#,
            r#"{"result":"success","outputs":{"routes":"","failure":""}}"#,
        ] {
            let given = Given {
                mode,
                selection,
                ..GIVEN
            };
            assert_eq!(with(given, &[]), [verdict], "{mode} {selection}");
        }
    }
}

#[test]
#[ignore = "needs jq"]
fn routes_must_belong_to_the_same_configuration() {
    for routes in [
        r#"{\"linux\":{}}"#,
        r#"{\"linux\":{},\"t-1\":{},\"t-2\":{},\"t-3\":{}}"#,
        "{",
        "7",
    ] {
        let selection = format!(r#"{{"result":"success","outputs":{{"routes":"{routes}"}}}}"#);
        let given = Given {
            selection: &selection,
            ..GIVEN
        };
        assert_eq!(
            with(given, &[]),
            ["select: the routes do not match the configuration"],
            "{routes}"
        );
    }
}

#[test]
#[ignore = "needs jq"]
fn only_success_counts_in_every_mode() {
    for (mode, selection) in [
        ("auto", ROUTES),
        ("auto", NOTHING),
        ("local_only", ROUTES),
        ("hosted_only", ROUTES),
    ] {
        let given = Given {
            mode,
            selection,
            ..GIVEN
        };
        for result in ["failure", "cancelled", "skipped", "timed_out", ""] {
            let shown = if result.is_empty() { "?" } else { result };
            for name in ["linux", "lint"] {
                let job = format!(r#""{name}":{{"result":"{result}","outputs":{{}}}}"#);
                assert_eq!(
                    with(given, &[&job]),
                    [format!("{name}: {shown}")],
                    "{mode} {selection}"
                );
            }
        }
    }
}

#[test]
#[ignore = "needs jq"]
fn every_check_must_have_run_once() {
    let missing = Given {
        checks: "linux t-1 t-2 windows",
        selection: NOTHING,
        ..GIVEN
    };
    assert_eq!(with(missing, &[]), ["windows: did not run"]);
    let missing = Given {
        hosted: "lint docs",
        ..GIVEN
    };
    assert_eq!(with(missing, &[]), ["docs: did not run"]);
    let extra = r#""extra":{"result":"success","outputs":{}}"#;
    assert_eq!(
        with(GIVEN, &[extra]),
        ["extra: is neither a check nor a split with a result"]
    );
    // `needs` without the selection looks like a selection without a result.
    let unselected = format!("{{{LINT_OK},{LINUX_OK},{TESTS_OK}}}");
    assert_eq!(
        verdict(GIVEN.environment_with(unselected)),
        ["select: is not in needs"]
    );
    let twice = Given {
        hosted: "lint linux",
        ..GIVEN
    };
    assert_eq!(with(twice, &[]), ["linux: is listed twice"]);
    let empty = Given {
        checks: "",
        selection: NOTHING,
        jobs: LINT_OK,
        ..GIVEN
    };
    assert_eq!(empty.verdict(), ["the configuration has no checks"]);
}

#[test]
#[ignore = "needs jq"]
fn a_split_with_a_gap_or_a_repeat_fails() {
    for (result, outputs, problems) in [
        // One part failed or was canceled, so it set no output.
        (
            "failure",
            r#""t-1":"2","t-2":"""#,
            &["tests: failure", "t-2: did not run"][..],
        ),
        (
            "cancelled",
            r#""t-1":"2""#,
            &["tests: cancelled", "t-2: did not run"],
        ),
        // The same, if the job's result did not show it.
        (
            "success",
            r#""t-1":"2","t-2":"""#,
            &["tests: has repeated or lost parts", "t-2: did not run"],
        ),
        // [t-1]
        ("success", r#""t-1":"1""#, &["t-2: did not run"]),
        // [t-1, t-1]: the second part overwrote the output of the first.
        (
            "success",
            r#""t-1":"2""#,
            &["tests: has repeated or lost parts", "t-2: did not run"],
        ),
        // [t-1, t-2, t-2]: every check ran, but one of them twice.
        (
            "success",
            r#""t-1":"3","t-2":"3""#,
            &["tests: has repeated or lost parts"],
        ),
        // [t-1, t-2, t-3]
        (
            "success",
            r#""t-1":"3","t-2":"3","t-3":"3""#,
            &["t-3: ran, but is not in the configuration"],
        ),
        // No part at all
        (
            "success",
            "",
            &[
                "tests: is neither a check nor a split with a result",
                "t-1: did not run",
                "t-2: did not run",
            ],
        ),
        (
            "skipped",
            "",
            &["tests: skipped", "t-1: did not run", "t-2: did not run"],
        ),
    ] {
        let tests = format!(r#""tests":{{"result":"{result}","outputs":{{{outputs}}}}}"#);
        assert_eq!(with(GIVEN, &[&tests]), problems, "{result} {outputs}");
    }
    let second = r#""more":{"result":"success","outputs":{"t-1":"1"}}"#;
    assert_eq!(with(GIVEN, &[second]), ["t-1: ran twice"]);
}

#[test]
#[ignore = "needs jq"]
fn only_a_declared_check_may_be_skipped() {
    let skipped = r#""linux":{"result":"skipped","outputs":{}}"#;
    let no_tests = r#""tests":{"result":"skipped","outputs":{}}"#;
    let package = r#""package":{"result":"skipped","outputs":{}}"#;
    let one_part = r#""tests":{"result":"success","outputs":{"t-1":"1"}}"#;
    for (unneeded, changed, verdict) in [
        ("linux", &[skipped][..], &["passed"][..]),
        ("linux", &[], &["passed"]),
        ("t-1", &[skipped], &["linux: skipped"]),
        // Only the job in `hosted` is left, as for a change to documents.
        ("linux t-1 t-2 tests", &[skipped, no_tests], &["passed"]),
        ("t-1 t-2 tests", &[no_tests], &["passed"]),
        ("t-1 t-2", &[no_tests], &["tests: skipped"]),
        (
            "tests",
            &[no_tests],
            &["t-1: did not run", "t-2: did not run"],
        ),
        // A job that the caller forgot to list is not hidden by the others.
        ("t-1 t-2 tests", &[no_tests, package], &["package: skipped"]),
        ("lint", &[r#""lint":{"result":"skipped"}"#], &["passed"]),
        ("t-2 tests", &[no_tests], &["t-1: did not run"]),
        (
            "linux",
            &[skipped, no_tests],
            &["tests: skipped", "t-1: did not run", "t-2: did not run"],
        ),
        ("t-2", &[one_part], &["passed"]),
        (
            "lin",
            &[],
            &["lin: is not needed, but is not a check either"],
        ),
        (
            "linux",
            &[r#""linux":{"result":"failure","outputs":{}}"#],
            &["linux: failure"],
        ),
        (
            "linux",
            &[r#""linux":{"result":"cancelled","outputs":{}}"#],
            &["linux: cancelled"],
        ),
        (
            "t-1 t-2",
            &[r#""tests":{"result":"cancelled","outputs":{}}"#],
            &["tests: cancelled"],
        ),
    ] {
        let given = Given { unneeded, ..GIVEN };
        assert_eq!(with(given, changed), verdict, "{unneeded} {changed:?}");
    }
    let all = Given {
        unneeded: "linux t-1 t-2 lint",
        ..GIVEN
    };
    assert_eq!(with(all, &[]), ["no check is needed"]);
}

#[test]
#[ignore = "needs jq"]
fn names_from_other_jobs_cannot_write_to_the_log() {
    let tests = r#""tests":{"result":"success","outputs":{"t-1":"3","t-2":"3","::warning::\n::error::x":"3"}}"#;
    assert_eq!(
        with(GIVEN, &[tests]),
        ["?: ran, but is not in the configuration"]
    );
}

/// From a listing to the required check. Every check of the batch runs on the
/// route that the selector chose, and no outage loses one.
#[test]
#[ignore = "needs jq"]
fn outages_change_the_routes_and_not_the_required_checks() {
    let setup = setup(&[WINDOWS, LINUX, FIXED]);
    for (runners, expected) in [
        (
            vec![pc_windows(), pc_linux(), box_windows()],
            ["box-windows", "pc-linux", "hosted-linux"],
        ),
        // One of two machines is off. The other has two environments and one
        // slot.
        (
            vec![pc_windows(), pc_linux(), offline(box_windows())],
            ["pc-windows", "hosted-linux", "hosted-linux"],
        ),
        (
            vec![
                offline(pc_windows()),
                offline(pc_linux()),
                offline(box_windows()),
            ],
            ["hosted-windows", "hosted-linux", "hosted-linux"],
        ),
    ] {
        let choices = listed(&setup, AUTO, &[page(&runners)]).result.unwrap();
        let (mut routes, mut jobs, mut used) = (Vec::new(), Vec::new(), Vec::new());
        for choice in &choices {
            let (CheckRoute::Local(id) | CheckRoute::Hosted(id)) = choice.route;
            used.push(id);
            routes.push(format!(r#"\"{}\":{{\"id\":\"{id}\"}}"#, choice.check));
            jobs.push(format!(r#""{}":{{"result":"success"}}"#, choice.check));
        }
        assert_eq!(used, expected);
        let selection = format!(
            r#"{{"result":"success","outputs":{{"routes":"{{{}}}"}}}}"#,
            routes.join(",")
        );
        let given = Given {
            checks: "windows linux fixed",
            hosted: "",
            selection: &selection,
            jobs: &jobs.join(","),
            ..GIVEN
        };
        assert_eq!(given.verdict(), PASSED);
        let lost = jobs[1..].join(",");
        assert_eq!(
            Given {
                jobs: &lost,
                ..given
            }
            .verdict(),
            ["windows: did not run"]
        );
    }
}

fn script() -> String {
    let text = fs::read_to_string(action("action.yml")).unwrap();
    let (_, script) = text.split_once("      run: |\n").unwrap();
    script.to_owned()
}

#[test]
fn the_action_passes_every_input_through_the_environment() {
    let text = fs::read_to_string(action("action.yml")).unwrap();
    assert!(!script().contains("${{"));
    for name in ["needs", "mode", "checks", "hosted", "unneeded", "select"] {
        let variable = name.to_uppercase();
        let line = format!("        {variable}: ${{{{ inputs.{name} }}}}\n");
        assert_eq!(text.matches(&line).count(), 1, "{name}");
        assert_eq!(text.matches(&format!("\n  {name}:\n")).count(), 1, "{name}");
    }
    assert_eq!(text.matches("${{").count(), 6);
    assert!(!text.contains("uses:") && !text.contains("secrets"));
}

/// Run the script as GitHub does for `shell: bash`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs jq"]
fn the_action_fails_unless_the_verdict_is_passed() {
    let run = |given: Given| {
        let mut bash = Command::new("bash");
        bash.args(["--noprofile", "--norc", "-eo", "pipefail", "-c", &script()]);
        bash.env("GITHUB_ACTION_PATH", action(""));
        bash.envs(given.environment()).output().unwrap()
    };
    let jobs = [LINT_OK, LINUX_OK, TESTS_OK].join(",");
    let passing = Given {
        jobs: &jobs,
        ..GIVEN
    };
    let output = run(passing);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"passed\n");
    let output = run(Given {
        jobs: LINT_OK,
        ..GIVEN
    });
    assert!(!output.status.success());
    assert!(output.stdout.starts_with(b"linux: did not run\n"));
    let broken = Given {
        jobs: "broken",
        ..GIVEN
    };
    assert!(!run(broken).status.success());
}
