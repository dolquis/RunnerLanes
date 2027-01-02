//! The supervisor lock between real processes.
//!
//! The tests start this same program again in a role. Each role ends by itself
//! after a limit, so a failed test leaves nothing behind.

use runnerlanes_supervisor::lock::{LockError, SupervisorLock};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const ROLE: &str = "SYNTHETIC_ROLE";
const DIRECTORY: &str = "SYNTHETIC_DIRECTORY";
const LIMIT: Duration = Duration::from_secs(30);

struct Directory(PathBuf);

impl Directory {
    fn new(test: &str) -> Self {
        let name = format!("runnerlanes-lock-{test}-{}", std::process::id());
        let path = env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn spawn(role: &str, directory: &Path) -> Child {
    Command::new(env::current_exe().unwrap())
        .args(["--exact", "role", "--nocapture"])
        .env(ROLE, role)
        .env(DIRECTORY, directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

/// The child's first line with an answer. The test harness prints others.
fn answer(child: &mut Child) -> String {
    let output = BufReader::new(child.stdout.take().unwrap());
    let mut lines = output.lines().map(Result::unwrap);
    lines
        .find_map(|line| line.split_once("answer:").map(|(_, rest)| rest.to_owned()))
        .expect("the child ended without an answer")
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < LIMIT, "{what}");
        sleep(Duration::from_millis(5));
    }
}

/// Not a test of its own. It does something only as a child of the others.
#[test]
fn role() {
    let Ok(role) = env::var(ROLE) else { return };
    let directory = PathBuf::from(env::var_os(DIRECTORY).unwrap());
    match role.as_str() {
        "supervisor" | "supervisor-with-worker" => {
            let lock = SupervisorLock::acquire(&directory.join("lock"));
            if role == "supervisor-with-worker" {
                let worker = spawn("worker", &directory);
                wait_for("the worker starts", || directory.join("running").exists());
                drop(worker);
            }
            match &lock {
                Ok(_) => println!("answer:held"),
                Err(LockError::Held) => println!("answer:refused"),
                Err(error) => println!("answer:{error}"),
            }
            std::io::stdout().flush().unwrap();
            // Hold the lock until the parent closes the input or kills this.
            let _ = std::io::stdin().read(&mut [0]);
        }
        "worker" => {
            fs::write(directory.join("running"), "").unwrap();
            let start = Instant::now();
            while !directory.join("stop").exists() && start.elapsed() < LIMIT {
                sleep(Duration::from_millis(5));
            }
            fs::write(directory.join("stopped"), "").unwrap();
        }
        _ => unreachable!(),
    }
    // Nobody reads what the test harness would print now.
    std::process::exit(0);
}

#[test]
fn one_of_two_simultaneous_supervisors_gets_the_lock() {
    for _ in 0..5 {
        let directory = Directory::new("race");
        let mut children = [0, 1].map(|_| spawn("supervisor", &directory.0));
        let mut answers = children.each_mut().map(answer);
        answers.sort();
        assert_eq!(answers, ["held", "refused"]);
        for mut child in children {
            drop(child.stdin.take());
            child.wait().unwrap();
        }
    }
}

#[test]
fn a_killed_supervisor_frees_the_lock_but_not_its_worker() {
    let directory = Directory::new("killed");
    let path = directory.0.join("lock");
    let mut supervisor = spawn("supervisor-with-worker", &directory.0);
    assert_eq!(answer(&mut supervisor), "held");
    assert!(matches!(
        SupervisorLock::acquire(&path),
        Err(LockError::Held)
    ));

    supervisor.kill().unwrap();
    supervisor.wait().unwrap();
    // The worker did not inherit the lock, so a new supervisor can look at it.
    let mut lock = None;
    wait_for("the lock is released", || {
        lock = SupervisorLock::acquire(&path).ok();
        lock.is_some()
    });
    assert!(!directory.0.join("stopped").exists());
    fs::write(directory.0.join("stop"), "").unwrap();
    wait_for("the worker ends", || directory.0.join("stopped").exists());
}

#[test]
fn an_unusable_path_is_not_reported_as_held() {
    let directory = Directory::new("unusable");
    let error = SupervisorLock::acquire(&directory.0.join("missing").join("lock")).unwrap_err();
    assert!(matches!(error, LockError::Io(_)));
    assert_eq!(error.to_string(), "lock_unavailable: NotFound");
}
