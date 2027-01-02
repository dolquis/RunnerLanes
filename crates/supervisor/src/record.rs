//! The saved form of the record, and the file that holds it.
//!
//! The text has one `name=value` line per field in a fixed order. The first line
//! is the version and the last one a CRC-32 of everything before it. A missing,
//! damaged or newer record is an error and is never replaced. Someone has to
//! find out which workers and registrations exist before the slot can be used.

use crate::lock::SupervisorLock;
use crate::ports::Store;
use crate::state::{limits, Claim, Outcome, Phase, Profile, Reason, Record, Stage, Work, WorkerId};
use runnerlanes_guard::workspace::is_label;
use runnerlanes_guard::Destination;
use std::fmt::{self, Write as _};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::str::{FromStr, Lines};

const HEADER: &str = "runnerlanes-record";
const VERSION: u32 = 1;
const MAX_LEN: u64 = 16 * 1024;
const ABSENT: &str = "-";

const DESTINATIONS: &[(&str, Destination)] = &[
    ("native", Destination::Native),
    ("guest", Destination::Guest),
];
const STAGES: &[(&str, Stage)] = &[
    ("preparing", Stage::Preparing),
    ("registering", Stage::Registering),
    ("handed_over", Stage::HandedOver),
    ("opening", Stage::Opening),
    ("accepting", Stage::Accepting),
    ("closing", Stage::Closing),
    ("retiring", Stage::Retiring),
];
const OUTCOMES: &[(&str, Outcome)] = &[
    ("no_job", Outcome::NoJob),
    ("served", Outcome::Served),
    ("withdrawn", Outcome::Withdrawn),
];
/// Reasons that block. The others are never saved.
const REASONS: &[(&str, Reason)] = &[
    ("unknown_registration", Reason::UnknownRegistration),
    ("registration_mismatch", Reason::RegistrationMismatch),
    ("unknown_worker", Reason::UnknownWorker),
    ("work_area_exists", Reason::WorkAreaExists),
    ("repository_refused", Reason::RepositoryRefused),
    ("too_many_failures", Reason::TooManyFailures),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordError {
    /// No record exists. Only [`RecordFile::initialize`] creates one.
    Missing,
    /// A record exists, so it cannot be initialized.
    Exists,
    Damaged,
    /// A newer program wrote it.
    NewerVersion,
    /// It belongs to another slot.
    OtherSlot,
    /// It could not be read back, so it was not written.
    Invalid,
    Io(io::ErrorKind),
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("record_missing"),
            Self::Exists => f.write_str("record_exists"),
            Self::Damaged => f.write_str("record_damaged"),
            Self::NewerVersion => f.write_str("record_newer_version"),
            Self::OtherSlot => f.write_str("record_other_slot"),
            Self::Invalid => f.write_str("record_invalid"),
            Self::Io(kind) => write!(f, "record_unavailable: {kind:?}"),
        }
    }
}

impl std::error::Error for RecordError {}

/// The record as text.
pub fn encode(record: &Record) -> String {
    let mut text = format!("{HEADER}={VERSION}\n");
    let mut line = |name: &str, value: &dyn fmt::Display| {
        // Writing to a string cannot fail.
        let _ = writeln!(text, "{name}={value}");
    };
    line("slot", &record.slot);
    line("next_number", &record.next_number);
    line("paused", &record.paused);
    line("failures", &record.failures);
    line("profile", &profile_text(&record.profile));
    let next = record.next_profile.as_ref().map(profile_text);
    line("next_profile", &next.as_deref().unwrap_or(ABSENT));
    let (phase, reason) = match &record.phase {
        Phase::Idle => ("idle", ABSENT),
        Phase::Occupied(_) => ("occupied", ABSENT),
        // A reason that is not in the table cannot be read back, so it would
        // keep the slot closed.
        Phase::Blocked { reason, .. } => ("blocked", name_of(REASONS, reason)),
    };
    line("phase", &phase);
    line("reason", &reason);
    line("work", &record.work().is_some());
    if let Some(work) = record.work() {
        line("work_number", &work.number);
        line("runner_name", &work.runner_name);
        line("work_profile", &profile_text(&work.profile));
        let worker = work.worker.as_ref().map(WorkerId::as_str);
        line("worker", &worker.unwrap_or(ABSENT));
        match work.claim {
            Claim::None => line("registration", &"none"),
            Claim::Unconfirmed => line("registration", &"unconfirmed"),
            Claim::Runner(id) => line("registration", &id),
        }
        line("stage", &name_of(STAGES, &work.stage));
        line("outcome", &name_of(OUTCOMES, &work.outcome));
        line("opened", &work.opened);
        line("removing", &work.removing);
    }
    let sum = checksum(text.as_bytes());
    let _ = writeln!(text, "crc32={sum:08x}");
    text
}

/// Read the text of a record. Anything that [`encode`] would not write is
/// damage.
pub fn decode(text: &str) -> Result<Record, RecordError> {
    let version = text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix(HEADER)?.strip_prefix('='))
        .and_then(|version| version.parse::<u32>().ok());
    if version.is_some_and(|version| version > VERSION) {
        return Err(RecordError::NewerVersion);
    }
    parse(text)
        .filter(|record| is_consistent(record) && encode(record) == text)
        .ok_or(RecordError::Damaged)
}

struct Fields<'t>(Lines<'t>);

impl<'t> Fields<'t> {
    fn text(&mut self, name: &str) -> Option<&'t str> {
        self.0.next()?.strip_prefix(name)?.strip_prefix('=')
    }

    fn parse<T: FromStr>(&mut self, name: &str) -> Option<T> {
        self.text(name)?.parse().ok()
    }

    fn one_of<T: Copy>(&mut self, name: &str, table: &[(&str, T)]) -> Option<T> {
        let text = self.text(name)?;
        table.iter().find(|(known, _)| *known == text).map(|e| e.1)
    }

    fn optional<T>(&mut self, name: &str, read: fn(&str) -> Option<T>) -> Option<Option<T>> {
        match self.text(name)? {
            ABSENT => Some(None),
            text => read(text).map(Some),
        }
    }
}

// Missing lines, extra lines and a wrong checksum show up when the caller
// compares the result with the text.
fn parse(text: &str) -> Option<Record> {
    let mut fields = Fields(text.lines());
    fields.text(HEADER)?;
    let slot = fields.text("slot")?.to_owned();
    let next_number = fields.parse("next_number")?;
    let paused = fields.parse("paused")?;
    let failures = fields.parse("failures")?;
    let profile = parse_profile(fields.text("profile")?)?;
    let next_profile = fields.optional("next_profile", parse_profile)?;
    let phase = fields.text("phase")?;
    let reason = fields.optional("reason", |text| {
        REASONS.iter().find(|(name, _)| *name == text).map(|e| e.1)
    })?;
    let work = if fields.parse("work")? {
        Some(Work {
            number: fields.parse("work_number")?,
            runner_name: fields.text("runner_name")?.to_owned(),
            profile: parse_profile(fields.text("work_profile")?)?,
            worker: fields.optional("worker", WorkerId::new)?,
            claim: match fields.text("registration")? {
                "none" => Claim::None,
                "unconfirmed" => Claim::Unconfirmed,
                id => Claim::Runner(id.parse().ok()?),
            },
            stage: fields.one_of("stage", STAGES)?,
            outcome: fields.one_of("outcome", OUTCOMES)?,
            opened: fields.parse("opened")?,
            removing: fields.parse("removing")?,
        })
    } else {
        None
    };
    let phase = match (phase, reason, work) {
        ("idle", None, None) => Phase::Idle,
        ("occupied", None, Some(work)) => Phase::Occupied(work),
        ("blocked", Some(reason), work) => Phase::Blocked { reason, work },
        _ => return None,
    };
    Some(Record {
        slot,
        next_number,
        paused,
        profile,
        next_profile,
        failures,
        phase,
    })
}

/// Whether the state machine could have produced the record.
fn is_consistent(record: &Record) -> bool {
    let budget = match &record.phase {
        Phase::Blocked {
            reason: Reason::TooManyFailures,
            work,
        } => work.is_none() && record.failures == limits::MAX_FAILURES,
        _ => record.failures < limits::MAX_FAILURES,
    };
    is_label(&record.slot)
        && record.next_number > 0
        && budget
        && record
            .work()
            .is_none_or(|work| is_possible(record, work, &record.phase))
}

fn is_possible(record: &Record, work: &Work, phase: &Phase) -> bool {
    let started = work.worker.is_some();
    let claimed = matches!(work.claim, Claim::Runner(id) if id > 0);
    let untouched = !work.opened && !work.removing;
    (1..record.next_number).contains(&work.number)
        && work.runner_name == record.runner_name(work.number)
        && match work.stage {
            Stage::Preparing | Stage::Registering if matches!(phase, Phase::Blocked { .. }) => {
                false
            }
            Stage::Preparing => !started && work.claim == Claim::None && untouched,
            Stage::Registering => started && work.claim == Claim::Unconfirmed && untouched,
            Stage::HandedOver => started && claimed && untouched,
            Stage::Opening | Stage::Accepting => {
                started && claimed && work.opened && !work.removing
            }
            Stage::Closing => started && claimed,
            Stage::Retiring => match work.claim {
                Claim::None => started || untouched,
                Claim::Unconfirmed => started && untouched,
                Claim::Runner(_) => started && claimed,
            },
        }
}

fn name_of<T: PartialEq>(table: &[(&'static str, T)], value: &T) -> &'static str {
    let entry = table.iter().find(|(_, known)| known == value);
    entry.map_or("unnamed", |(name, _)| name)
}

// Names and labels contain no comma.
fn profile_text(profile: &Profile) -> String {
    format!(
        "{},{},{},{},{}",
        profile.name(),
        profile.repository(),
        name_of(DESTINATIONS, &profile.destination()),
        profile.purpose(),
        profile.acceptance()
    )
}

fn parse_profile(text: &str) -> Option<Profile> {
    let parts: Vec<&str> = text.split(',').collect();
    let &[name, repository, destination, purpose, acceptance] = parts.as_slice() else {
        return None;
    };
    let destination = DESTINATIONS.iter().find(|(n, _)| *n == destination)?.1;
    Profile::new(
        name,
        repository.parse().ok()?,
        destination,
        purpose,
        acceptance,
    )
    .ok()
}

/// CRC-32 as in zlib. It finds accidental damage, not tampering.
pub fn checksum(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
            (sum >> 1) ^ (0xedb8_8320 & (sum & 1).wrapping_neg())
        })
    })
}

/// Read a record, and no more than a record can have.
pub fn read(source: impl Read) -> Result<Record, RecordError> {
    let mut bytes = Vec::new();
    source
        .take(MAX_LEN + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| RecordError::Io(error.kind()))?;
    if bytes.len() as u64 > MAX_LEN {
        return Err(RecordError::Damaged);
    }
    decode(std::str::from_utf8(&bytes).map_err(|_| RecordError::Damaged)?)
}

/// The record's file. Keep it in a directory that only the management account
/// can write, apart from the lock file.
pub struct RecordFile {
    path: PathBuf,
}

impl RecordFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Read the record of `slot`. An error leaves the file as it is, and nothing
    /// can be saved.
    pub fn load(&self, lock: &SupervisorLock, slot: &str) -> Result<OpenRecord, RecordError> {
        let file = File::open(&self.path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => RecordError::Missing,
            kind => RecordError::Io(kind),
        })?;
        let record = read(file)?;
        if record.slot != slot {
            return Err(RecordError::OtherSlot);
        }
        Ok(self.open(lock, record))
    }

    /// Create the first record on a new machine. This is an explicit operation,
    /// never a reaction to [`RecordError::Missing`].
    pub fn initialize(
        &self,
        lock: &SupervisorLock,
        record: &Record,
    ) -> Result<OpenRecord, RecordError> {
        match fs::symlink_metadata(&self.path) {
            Ok(_) => Err(RecordError::Exists),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut open = self.open(lock, record.clone());
                open.save(record)?;
                Ok(open)
            }
            Err(error) => Err(RecordError::Io(error.kind())),
        }
    }

    fn open(&self, lock: &SupervisorLock, record: Record) -> OpenRecord {
        OpenRecord {
            path: self.path.clone(),
            record,
            _lock: lock.share(),
        }
    }
}

/// A record that was read or created under the lock, which it keeps. Only this
/// value can replace the file.
pub struct OpenRecord {
    path: PathBuf,
    record: Record,
    _lock: SupervisorLock,
}

impl fmt::Debug for OpenRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The path is a private detail of the machine.
        f.write_str("OpenRecord(..)")
    }
}

impl Store for OpenRecord {
    type Error = RecordError;

    fn record(&self) -> Record {
        self.record.clone()
    }

    // The rename swaps the complete new file in, so a crash leaves the old or
    // the new record. If only the last step on Unix fails, the new one is
    // already visible in spite of the error. A power failure can undo a rename
    // that succeeded, and with it the last pause, profile change or failure.
    // The listing and an existing work area reveal a number that is used again.
    fn save(&mut self, record: &Record) -> Result<(), RecordError> {
        if record.slot != self.record.slot {
            return Err(RecordError::OtherSlot);
        }
        // A smaller number would be used again.
        let repeats = record.next_number < self.record.next_number;
        let text = encode(record);
        if repeats || decode(&text).as_ref() != Ok(record) {
            return Err(RecordError::Invalid);
        }
        let mut name = self.path.clone().into_os_string();
        name.push(".new");
        let new = Path::new(&name);
        let write = || -> io::Result<()> {
            let mut file = File::create(new)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(new, &self.path)?;
            #[cfg(unix)]
            if let Some(directory) = self.path.parent() {
                let current = directory.as_os_str().is_empty();
                File::open(if current { Path::new(".") } else { directory })?.sync_all()?;
            }
            Ok(())
        };
        write().map_err(|error| RecordError::Io(error.kind()))?;
        self.record = record.clone();
        Ok(())
    }
}
