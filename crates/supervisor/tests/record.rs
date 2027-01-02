//! The saved record: round trips, damage, versions and the file.

mod common;

use common::{guest, native};
use runnerlanes_supervisor::lock::SupervisorLock;
use runnerlanes_supervisor::ports::Store;
use runnerlanes_supervisor::record::*;
use runnerlanes_supervisor::state::*;
use std::fs;
use std::path::PathBuf;

fn work(stage: Stage, claim: Claim) -> Work {
    Work {
        number: 4,
        runner_name: "rl-slot-a-4".into(),
        profile: native(),
        worker: (stage != Stage::Preparing).then(|| WorkerId::new("boot=1:77,x-").unwrap()),
        claim,
        stage,
        outcome: Outcome::NoJob,
        opened: matches!(stage, Stage::Opening | Stage::Accepting),
        removing: false,
    }
}

fn record(phase: Phase) -> Record {
    Record {
        next_number: 5,
        paused: false,
        next_profile: Some(guest()),
        failures: 2,
        phase,
        ..Record::first("slot-a", native()).unwrap()
    }
}

fn records() -> Vec<Record> {
    use Stage::*;
    let mut records = vec![
        Record::first("slot-a", native()).unwrap(),
        record(Phase::Idle),
    ];
    let stages = [
        (Preparing, Claim::None),
        (Registering, Claim::Unconfirmed),
        (HandedOver, Claim::Runner(101)),
        (Opening, Claim::Runner(101)),
        (Accepting, Claim::Runner(101)),
        (Closing, Claim::Runner(101)),
        (Retiring, Claim::Runner(u64::MAX)),
        (Retiring, Claim::Unconfirmed),
        (Retiring, Claim::None),
    ];
    for (stage, claim) in stages {
        for outcome in [Outcome::NoJob, Outcome::Served, Outcome::Withdrawn] {
            records.push(record(Phase::Occupied(Work {
                outcome,
                removing: outcome == Outcome::Withdrawn,
                ..work(stage, claim)
            })));
        }
    }
    for reason in [
        Reason::UnknownRegistration,
        Reason::RegistrationMismatch,
        Reason::UnknownWorker,
        Reason::WorkAreaExists,
        Reason::RepositoryRefused,
        Reason::TooManyFailures,
    ] {
        records.push(record(Phase::Blocked { reason, work: None }));
        for (stage, claim) in &stages[2..] {
            let work = Some(work(*stage, *claim));
            records.push(record(Phase::Blocked { reason, work }));
        }
    }
    records
}

#[test]
fn every_kind_of_record_survives_a_round_trip() {
    for record in records() {
        assert_eq!(decode(&encode(&record)), Ok(record));
    }
}

#[test]
fn the_text_of_version_1_is_fixed() {
    let text = encode(&record(Phase::Occupied(work(
        Stage::Accepting,
        Claim::Runner(101),
    ))));
    let (body, sum) = text.rsplit_once("crc32=").unwrap();
    assert_eq!(
        body,
        "runnerlanes-record=1\n\
         slot=slot-a\n\
         next_number=5\n\
         paused=false\n\
         failures=2\n\
         profile=win,7,native,pc-win,pc-win-open\n\
         next_profile=wsl,8,guest,pc-wsl,pc-wsl-open\n\
         phase=occupied\n\
         reason=-\n\
         work=true\n\
         work_number=4\n\
         runner_name=rl-slot-a-4\n\
         work_profile=win,7,native,pc-win,pc-win-open\n\
         worker=boot=1:77,x-\n\
         registration=101\n\
         stage=accepting\n\
         outcome=no_job\n\
         opened=true\n\
         removing=false\n"
    );
    assert_eq!(sum.len(), 9);
    // The published check value of CRC-32.
    assert_eq!(checksum(b"123456789"), 0xcbf4_3926);
}

#[test]
fn a_cut_or_a_changed_byte_is_found_at_every_position() {
    for record in records() {
        let text = encode(&record);
        for end in 0..text.len() {
            assert!(decode(&text[..end]).is_err(), "cut at {end}");
        }
        for position in 0..text.len() {
            for bit in 0..7 {
                let mut bytes = text.clone().into_bytes();
                bytes[position] ^= 1 << bit;
                let changed = String::from_utf8(bytes).unwrap();
                assert!(decode(&changed).is_err(), "{position}:{bit}");
            }
        }
        for extra in ["\n", " ", "x=1\n", &text] {
            assert!(decode(&format!("{text}{extra}")).is_err());
            assert!(decode(&format!("{extra}{text}")).is_err());
        }
        assert!(decode(&text.replace('\n', "\r\n")).is_err());
    }
}

/// Write a correct checksum under a changed text.
fn resealed(text: &str, from: &str, to: &str) -> String {
    let (body, _) = text.rsplit_once("crc32=").unwrap();
    assert!(body.contains(from), "{from}");
    let body = body.replacen(from, to, 1);
    format!("{body}crc32={:08x}\n", checksum(body.as_bytes()))
}

#[test]
fn a_contradictory_record_is_damaged_even_with_a_correct_checksum() {
    let text = encode(&record(Phase::Occupied(work(
        Stage::Accepting,
        Claim::Runner(101),
    ))));
    assert_eq!(resealed(&text, "slot=slot-a", "slot=slot-a"), text);
    for (from, to) in [
        ("next_number=5", "next_number=4"),
        ("next_number=5", "next_number=05"),
        ("runner_name=rl-slot-a-4", "runner_name=rl-slot-a-3"),
        ("registration=101", "registration=0"),
        ("registration=101", "registration=none"),
        ("worker=boot=1:77,x-", "worker=-"),
        ("opened=true", "opened=false"),
        ("stage=accepting", "stage=registering"),
        ("stage=accepting", "stage=unknown"),
        ("phase=occupied", "phase=idle"),
        ("reason=-", "reason=unknown_worker"),
        ("profile=win,7", "profile=win,0"),
        ("slot=slot-a", "slot=Slot-a"),
        ("paused=false", "pause=false"),
    ] {
        let changed = resealed(&text, from, to);
        assert_eq!(decode(&changed), Err(RecordError::Damaged), "{to}");
    }
}

#[test]
fn a_block_before_the_handover_is_damaged() {
    for (stage, claim) in [
        (Stage::Preparing, Claim::None),
        (Stage::Registering, Claim::Unconfirmed),
    ] {
        let text = encode(&record(Phase::Blocked {
            reason: Reason::UnknownWorker,
            work: Some(work(stage, claim)),
        }));
        assert_eq!(decode(&text), Err(RecordError::Damaged));
    }
}

#[test]
fn a_newer_version_is_not_called_damaged() {
    let text = encode(&record(Phase::Idle));
    for newer in ["runnerlanes-record=2", "runnerlanes-record=10"] {
        let changed = text.replacen("runnerlanes-record=1", newer, 1);
        assert_eq!(decode(&changed), Err(RecordError::NewerVersion));
    }
    let older = resealed(&text, "record=1", "record=0");
    assert_eq!(decode(&older), Err(RecordError::Damaged));
}

struct Directory(PathBuf);

impl Directory {
    fn new(test: &str) -> Self {
        let name = format!("runnerlanes-record-{test}-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn lock(&self) -> SupervisorLock {
        SupervisorLock::acquire(&self.0.join("lock")).unwrap()
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn only_an_explicit_operation_creates_the_first_record() {
    let directory = Directory::new("first");
    let path = directory.0.join("record");
    let mut file = RecordFile::new(&path);
    let lock = directory.lock();
    assert_eq!(file.load(&lock, "slot-a"), Err(RecordError::Missing));
    assert!(!path.exists());

    let first = Record::first("slot-a", native()).unwrap();
    file.initialize(&lock, &first).unwrap();
    assert_eq!(file.load(&lock, "slot-a"), Ok(first.clone()));
    assert_eq!(file.load(&lock, "slot-b"), Err(RecordError::OtherSlot));

    let later = record(Phase::Idle);
    file.save(&later).unwrap();
    assert_eq!(file.initialize(&lock, &first), Err(RecordError::Exists));
    assert_eq!(file.load(&lock, "slot-a"), Ok(later));
}

#[test]
fn a_damaged_file_is_kept_and_never_replaced() {
    let directory = Directory::new("damaged");
    let path = directory.0.join("record");
    let file = RecordFile::new(&path);
    let lock = directory.lock();
    let long = "x".repeat(20_000);
    for content in [
        &b""[..],
        b"\xff\xfe",
        b"runnerlanes-record=1\n",
        long.as_bytes(),
    ] {
        fs::write(&path, content).unwrap();
        assert_eq!(file.load(&lock, "slot-a"), Err(RecordError::Damaged));
        let first = Record::first("slot-a", native()).unwrap();
        let result = file.initialize(&lock, &first);
        assert_eq!(result, Err(RecordError::Exists));
        assert_eq!(fs::read(&path).unwrap(), content);
    }
}

#[test]
fn an_interrupted_write_leaves_the_previous_record() {
    let directory = Directory::new("interrupted");
    let path = directory.0.join("record");
    let mut file = RecordFile::new(&path);
    let lock = directory.lock();
    let old = record(Phase::Idle);
    let new = record(Phase::Occupied(work(Stage::Preparing, Claim::None)));
    file.save(&old).unwrap();
    // A crash before the rename leaves any part of the new file.
    let text = encode(&new);
    let unfinished = directory.0.join("record.new");
    for end in [0, 1, text.len() / 2, text.len()] {
        fs::write(&unfinished, &text[..end]).unwrap();
        assert_eq!(file.load(&lock, "slot-a"), Ok(old.clone()));
    }
    file.save(&new).unwrap();
    assert_eq!(file.load(&lock, "slot-a"), Ok(new.clone()));
    assert!(!unfinished.exists());

    // A failed write reports the error and keeps the record.
    fs::create_dir(&unfinished).unwrap();
    assert!(matches!(file.save(&old), Err(RecordError::Io(_))));
    assert_eq!(file.load(&lock, "slot-a"), Ok(new));
}
