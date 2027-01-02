//! What a worker receives and what the management side writes.
//!
//! Secrets are synthetic repeated characters. Assertions report positions and
//! never print the text they examine.

use runnerlanes_guard::environment::{Allowlist, Problem, Source::*};
use runnerlanes_guard::handoff::{InvalidHook, JitConfig, JobHook};
use runnerlanes_guard::secrecy::{Redactor, Secret};
use runnerlanes_guard::{Destination, Os};
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::panic;
use std::path::Path as FilePath;
use std::process::{Command, Stdio};

const ROLE: &str = "WORKER_ROLE";
const JIT_VARIABLE: &str = "ACTIONS_RUNNER_INPUT_JITCONFIG";
const HOOK_VARIABLE: &str = "ACTIONS_RUNNER_HOOK_JOB_STARTED";

fn here() -> Os {
    if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::MacOs
    } else {
        Os::Linux
    }
}

fn management() -> Secret {
    Secret::new("m".repeat(40)).unwrap()
}

fn jit() -> JitConfig {
    JitConfig::new(&format!("ey{}", "J".repeat(62))).unwrap()
}

fn strings(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    pairs.iter().map(|(k, v)| (k.into(), v.into())).collect()
}

// Run one test of this executable as the child process.
fn child(role: &str, redactor: &Redactor) -> Command {
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "child_process",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("LEFTOVER", "x")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let rules = [
        ("SystemRoot", Inherit),
        ("LANG", Inherit),
        (ROLE, Fixed(role)),
    ];
    let rules = Allowlist::new(here(), Destination::Native, &rules).unwrap();
    let mut parent: Vec<_> = env::vars_os().collect();
    parent.extend(strings(&[("LANG_EXTRA", "x"), ("VAULT_COPY", "x")]));
    rules.build(parent, redactor).unwrap().apply(&mut command);
    command
}

// Does nothing unless another test started this executable with a role.
#[test]
fn child_process() {
    let Ok(role) = env::var(ROLE) else { return };
    let mut out = io::stdout();
    match role.as_str() {
        "names" => {
            for (name, _) in env::vars_os() {
                writeln!(out, "\nname={}", name.to_string_lossy()).unwrap();
            }
        }
        "launcher" => {
            let config = JitConfig::receive(io::stdin()).unwrap();
            let command = child("runner", &Redactor::new([config.secret()]));
            let runner = config.start(command).unwrap();
            out.write_all(&runner.wait_with_output().unwrap().stdout)
                .unwrap();
            let kept = env::var_os(JIT_VARIABLE).is_some();
            writeln!(out, "\nlauncher_kept={kept}").unwrap();
        }
        "runner" => {
            let config = jit();
            let expected = config.secret().expose();
            let same = env::var_os(JIT_VARIABLE).unwrap().as_encoded_bytes() == expected;
            let in_arguments = env::args_os().any(|a| a.as_encoded_bytes() == expected);
            writeln!(out, "\nreceived={same} in_arguments={in_arguments}").unwrap();
        }
        "hooked" => {
            let config = env::var_os(JIT_VARIABLE).is_some();
            let hook = env::var_os(HOOK_VARIABLE).is_some_and(|hook| hook == *hook_path());
            writeln!(out, "\nconfig={config} hook={hook}").unwrap();
        }
        // A receiver that leaves without reading.
        "gone" => std::process::exit(4),
        // A careless worker that repeats its registration material.
        "echo" | "cut" => {
            let mut text = vec![];
            io::stdin().read_to_end(&mut text).unwrap();
            if role == "cut" {
                text.truncate(text.len() / 2);
            }
            for piece in text.chunks(5) {
                out.write_all(piece).unwrap();
                out.flush().unwrap();
            }
            io::stderr().write_all(&text).unwrap();
            // Leave before the test harness can write after the value.
            std::process::exit(if role == "cut" { 3 } else { 0 });
        }
        _ => unreachable!(),
    }
}

#[test]
fn only_allowed_variables_reach_a_real_process() {
    let output = child("names", &Redactor::new([])).output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let names: Vec<_> = text
        .lines()
        .filter_map(|line| line.strip_prefix("name="))
        // macOS and the coverage runtime add these to a process by themselves.
        .filter(|name| !["__CF_USER_TEXT_ENCODING", "__LLVM_PROFILE_RT_INIT_ONCE"].contains(name))
        .collect();
    assert!(names.contains(&ROLE));
    for name in names {
        assert!(
            name == ROLE || name == "LANG" || name.eq_ignore_ascii_case("SystemRoot"),
            "unexpected variable {name}"
        );
    }
}

#[test]
fn the_configuration_travels_on_standard_input_only() {
    let config = jit();
    let redactor = Redactor::new([config.secret()]);
    let mut process = child("launcher", &redactor).spawn().unwrap();
    config.send(process.stdin.take().unwrap()).unwrap();
    let output = process.wait_with_output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("received=true in_arguments=false\n"));
    assert!(text.contains("launcher_kept=false\n"));
}

#[test]
fn other_registration_material_is_refused() {
    let long = "ey".repeat(20_000);
    for text in [
        "",
        "ey",
        &"A".repeat(32),
        "eyJJJJJJJJ",
        "ey-_JJJJ",
        "exJJJJJJ",
        "ezJJJJJJ",
        // Three padding characters, then `{$` and `{` with a NUL character.
        "eyJJJ===",
        "eyQJJJJJ",
        "ewAJJJJJ",
        &long,
    ] {
        assert!(JitConfig::new(text).is_err());
        assert!(JitConfig::receive(text.as_bytes()).is_err());
    }
    // An object can start with a quote or with any JSON white space.
    for text in [
        "eyJJJJJJJJJ=",
        "eyAJJJJJ",
        "ewkJJJJJ",
        "ewoJJJJJ",
        "ew0JJJJJ",
    ] {
        assert!(JitConfig::new(text).is_ok());
    }
    // Only the length differs.
    for (length, accepted) in [(30_000, true), (30_004, false)] {
        let text = format!("ey{}", "J".repeat(length - 2));
        assert_eq!(JitConfig::new(&text).is_ok(), accepted, "{length}");
        let received = JitConfig::receive(text.as_bytes());
        assert_eq!(received.is_ok(), accepted, "{length}");
    }
}

// The text outputs of one worker. Real IPC, logging and crash handlers would
// replace these buffers.
struct Outputs(BTreeMap<&'static str, Vec<u8>>);

impl Outputs {
    fn leaks(&self, redactor: &Redactor) -> Vec<&'static str> {
        let sinks: Vec<_> = self.0.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        let found: Vec<_> = redactor.scan(&sinks).iter().map(|leak| leak.sink).collect();
        // Check plain text without the redactor's own patterns as well.
        for (name, text) in &sinks {
            let raw = ["mmmm", "JJJJ", "bW1t"]
                .iter()
                .any(|part| text.windows(4).any(|window| window == part.as_bytes()));
            assert_eq!(raw, found.contains(name), "disagreement about {name}");
        }
        found
    }
}

#[derive(Clone, Copy)]
enum Path {
    Normal,
    StartFailure,
    HandoffFailure,
    Disconnect,
}

fn run(path: Path) -> (Outputs, Redactor, &'static str) {
    let (management, config) = (management(), jit());
    let redactor = Redactor::new([&management, config.secret()]);
    let mut command = match path {
        Path::Normal => child("echo", &redactor),
        Path::HandoffFailure => child("gone", &redactor),
        Path::StartFailure => {
            let mut command = Command::new("synthetic-runner-that-does-not-exist");
            let rules = [("LANG", Fixed("C"))];
            let rules = Allowlist::new(here(), Destination::Native, &rules).unwrap();
            rules.build([], &redactor).unwrap().apply(&mut command);
            command
        }
        Path::Disconnect => child("cut", &redactor),
    };

    let mut log = redactor.writer(vec![]);
    // Careless messages that quote the credential and a header built from it.
    log.write_all(b"using ").unwrap();
    log.write_all(management.expose()).unwrap();
    log.write_all(b"\nAuthorization: Basic eDpt").unwrap();
    log.write_all("bW1t".repeat(13).as_bytes()).unwrap();
    log.write_all(b"\n").unwrap();
    writeln!(log, "{config:?}").unwrap();
    let arguments = command.get_args().map(|a| a.as_encoded_bytes());
    let arguments = arguments.collect::<Vec<_>>().join(&b' ');
    // A launcher starts the runner with the configuration. The supervisor
    // starts a launcher without it and sends it afterwards.
    let (started, config) = match path {
        Path::StartFailure => (config.start(command), None),
        _ => (command.spawn(), Some(config)),
    };
    // Error text is checked before redaction, which could hide a leak.
    let plain = |error: io::Error| {
        let text = format!("{error} {error:?}");
        assert!(redactor.scan(&[("error", text.as_bytes())]).is_empty());
        text
    };
    let reason = match started {
        Err(error) => {
            writeln!(log, "start failed: {}", plain(error)).unwrap();
            "start_failed"
        }
        Ok(mut process) => {
            let input = process.stdin.take().unwrap();
            if matches!(path, Path::HandoffFailure) {
                // Wait first, so that the write meets a closed pipe.
                process.wait().unwrap();
            }
            let sent = config.unwrap().send(input).map_err(plain);
            if let Err(error) = &sent {
                writeln!(log, "handoff failed: {error}").unwrap();
            }
            // Each stream can stop inside a secret, so each has its own writer.
            let mut stdout = redactor.writer(vec![]);
            let mut stderr = redactor.writer(vec![]);
            io::copy(&mut process.stdout.take().unwrap(), &mut stdout).unwrap();
            io::copy(&mut process.stderr.take().unwrap(), &mut stderr).unwrap();
            for stream in [stdout, stderr] {
                log.write_all(&stream.finish().unwrap()).unwrap();
            }
            if sent.is_err() {
                "handoff_failed"
            } else if process.wait().unwrap().success() {
                "completed"
            } else {
                "disconnected"
            }
        }
    };

    // `resume_unwind` skips the panic hook, which would print the payload.
    let payload = [b"panicked with ", management.expose()].concat();
    let payload = panic::catch_unwind(|| panic::resume_unwind(Box::new(payload))).unwrap_err();
    let crash = redactor.redact(payload.downcast_ref::<Vec<u8>>().unwrap());

    let reply = format!(r#"{{"version":1,"request_id":"demo-7","reason":"{reason}"}}"#);
    let diagnosis = format!("{management:?} {reason}");
    let outputs = Outputs(BTreeMap::from([
        ("arguments", arguments),
        ("crash", crash),
        ("diagnosis", diagnosis.into_bytes()),
        ("log", log.finish().unwrap()),
        ("reply", reply.into_bytes()),
    ]));
    (outputs, redactor, reason)
}

#[test]
fn no_output_contains_a_secret_on_any_path() {
    for (path, expected) in [
        (Path::Normal, "completed"),
        (Path::StartFailure, "start_failed"),
        (Path::HandoffFailure, "handoff_failed"),
        (Path::Disconnect, "disconnected"),
    ] {
        let (outputs, redactor, reason) = run(path);
        assert_eq!(reason, expected);
        assert_eq!(outputs.leaks(&redactor), [""; 0], "{reason}");
        assert!(outputs.0["log"].starts_with(b"using [redacted]\n"));
    }
}

#[test]
fn a_planted_secret_is_reported_by_name_and_position_only() {
    let (clean, redactor, _) = run(Path::Normal);
    for name in clean.0.keys() {
        for planted in ["m".repeat(40), "bW1t".repeat(14)] {
            let mut outputs = Outputs(clean.0.clone());
            let offset = outputs.0[name].len() + 1;
            let text = outputs.0.get_mut(name).unwrap();
            text.extend([b" ", planted.as_bytes()].concat());
            assert_eq!(outputs.leaks(&redactor), [*name]);

            let leak = redactor.scan(&[(name, &outputs.0[name])])[0];
            assert_eq!(leak.offset, offset);
            let report = format!("{leak:?}");
            assert!(redactor.scan(&[("report", report.as_bytes())]).is_empty());
        }
    }
}

#[test]
fn unsafe_rules_are_refused_by_position() {
    use Destination::{Guest, Native};
    use Problem::*;
    for (os, destination, name, source, problem) in [
        (Os::Linux, Native, "", Inherit, InvalidName),
        (Os::Linux, Native, "1A", Inherit, InvalidName),
        (Os::Linux, Native, "A=B", Inherit, InvalidName),
        (Os::Linux, Native, "FIRST", Inherit, DuplicateName),
        (Os::Windows, Native, "first", Inherit, DuplicateName),
        (Os::Linux, Native, "GITHUB_ANY", Fixed("x"), ManagementName),
        (Os::Linux, Native, "ACTIONS_ANY", Fixed("x"), ManagementName),
        (Os::Linux, Native, "github_any", Fixed("x"), ManagementName),
        (
            Os::Linux,
            Native,
            "RUNNERLANES_ANY",
            Inherit,
            ManagementName,
        ),
        (Os::MacOs, Native, "SSH_AUTH_SOCK", Inherit, ManagementName),
        (Os::Linux, Native, "GH_TOKEN", Inherit, ManagementName),
        (Os::Linux, Native, "MY_KEY_ID", Inherit, ManagementName),
        (Os::Windows, Native, "Path", Inherit, MustBeFixed),
        (Os::MacOs, Native, "HOME", Inherit, MustBeFixed),
        (Os::Linux, Native, "XDG_ANY", Inherit, MustBeFixed),
        (Os::Linux, Native, "CARGO_HOME", Inherit, MustBeFixed),
        (Os::Linux, Guest, "LANG", Inherit, InheritedByGuest),
        (Os::Linux, Native, "LANG", Fixed("a\0b"), InvalidValue),
    ] {
        let rules = [("FIRST", Fixed("x")), (name, source)];
        let error = Allowlist::new(os, destination, &rules).err().unwrap();
        assert_eq!((error.rule, error.problem), (1, problem), "{name}");
    }
    for word in [
        "TOKEN",
        "TOKENS",
        "SECRET",
        "SECRETS",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "CREDENTIALS",
        "KEY",
    ] {
        for name in [word.to_owned(), format!("my_{word}_2").to_lowercase()] {
            let error = Allowlist::new(Os::Linux, Native, &[(&name, Fixed("x"))]);
            assert_eq!(error.err().unwrap().problem, ManagementName, "{name}");
        }
    }
    let fixed = [("PATH", Fixed("/bin")), ("ProgramFiles(x86)", Fixed("x"))];
    assert!(Allowlist::new(Os::Linux, Guest, &fixed).is_ok());
}

#[test]
fn values_come_from_the_rule_or_from_one_parent_variable() {
    let build = |os, rules: &[_], parent: &[_]| {
        let rules = Allowlist::new(os, Destination::Native, rules).unwrap();
        let built = rules.build(strings(parent), &Redactor::new([&management()]))?;
        Ok::<_, runnerlanes_guard::environment::EnvironmentError>(
            built
                .iter()
                .map(|(k, v)| format!("{k}={}", v.to_str().unwrap()))
                .collect::<Vec<_>>(),
        )
    };
    let rules = [
        ("PATH", Fixed("/bin")),
        ("Lang", Inherit),
        ("GONE", Inherit),
    ];
    let parent = [("PATH", "/home"), ("LANG", "C"), ("OTHER", "x")];
    assert_eq!(
        build(Os::Windows, &rules, &parent).unwrap(),
        ["PATH=/bin", "Lang=C"]
    );
    assert_eq!(build(Os::Linux, &rules, &parent).unwrap(), ["PATH=/bin"]);

    let twice = [("LANG", "C"), ("lang", "D")];
    let error = build(Os::Windows, &rules, &twice).unwrap_err();
    assert_eq!((error.rule, error.problem), (1, Problem::AmbiguousParent));

    let secret = format!("x{}", "m".repeat(40));
    for (rules, parent) in [
        ([("LANG", Inherit)], [("LANG", secret.as_str())]),
        ([("LANG", Fixed(&secret))], [("LANG", "C")]),
    ] {
        let error = build(Os::Linux, &rules, &parent).unwrap_err();
        assert_eq!((error.rule, error.problem), (0, Problem::SecretValue));
    }
}

#[test]
fn debug_output_of_an_environment_omits_values() {
    let rules = [("LANG", Fixed("synthetic-value"))];
    let rules = Allowlist::new(Os::Linux, Destination::Guest, &rules).unwrap();
    let built = rules.build([], &Redactor::new([])).unwrap();
    assert_eq!(format!("{built:?}"), r#"["LANG"]"#);
}

fn hook_path() -> &'static FilePath {
    FilePath::new(if cfg!(windows) {
        r"C:\synthetic\check.ps1"
    } else {
        "/synthetic/check.sh"
    })
}

#[test]
fn the_runner_gets_the_hook_only_through_its_own_entry() {
    let hook = JobHook::new(hook_path()).unwrap();
    let redactor = Redactor::new([]);
    let run = |start: &dyn Fn(Command) -> std::process::Child| {
        let output = start(child("hooked", &redactor)).wait_with_output();
        String::from_utf8(output.unwrap().stdout).unwrap()
    };
    let text = run(&|command| jit().start_with_hook(command, &hook).unwrap());
    assert!(text.contains("\nconfig=true hook=true"));
    let text = run(&|command| jit().start(command).unwrap());
    assert!(text.contains("\nconfig=true hook=false"));

    let rules = [(HOOK_VARIABLE, Fixed("x"))];
    let error = Allowlist::new(here(), Destination::Native, &rules).err();
    assert_eq!(error.unwrap().problem, Problem::ManagementName);
}

#[test]
fn a_hook_needs_an_absolute_path_to_a_supported_script() {
    let absolute = hook_path();
    for path in [
        FilePath::new("check.sh").to_owned(),
        FilePath::new("").to_owned(),
        absolute.with_extension(""),
        absolute.with_extension("cmd"),
        absolute.join("../check.ps1"),
        absolute.join("../check.sh"),
    ] {
        assert_eq!(JobHook::new(&path), Err(InvalidHook), "{path:?}");
    }
    if cfg!(windows) {
        for path in [
            r"\\server\share\check.ps1",
            "//server/share/check.ps1",
            r"\\?\UNC\server\share\check.ps1",
            r"\\?\C:\synthetic\check.ps1",
            r"\\.\C:\synthetic\check.ps1",
            r"\synthetic\check.ps1",
            r"C:check.ps1",
        ] {
            let result = JobHook::new(FilePath::new(path));
            assert_eq!(result, Err(InvalidHook), "{path}");
        }
    }
    let hook = JobHook::new(absolute).unwrap();
    assert_eq!(format!("{hook:?}"), "JobHook(..)");
}
