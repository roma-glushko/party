//! Structured execution trace for P program model checking.
//! Records all runtime events for counterexample reporting.
//! Inspired by Go's runtime/trace — always-on, structured, low overhead.

use std::fmt;

/// A single trace event capturing a runtime action.
#[derive(Debug, Clone)]
pub struct TraceEvent {
    pub seq: usize,
    pub kind: TraceKind,
    pub machine: String,
    pub machine_id: usize,
    pub state: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TraceKind {
    CreateMachine,
    StateTransition,
    SendEvent,
    RaiseEvent,
    AnnounceEvent,
    DequeueEvent,
    ReceiveEvent,
    GotoState,
    AssertionFailed,
    UnhandledEvent,
    Halted,
    LivenessViolation,
    Error,
}

impl fmt::Display for TraceEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind_str = match &self.kind {
            TraceKind::CreateMachine => "create",
            TraceKind::StateTransition => "->",
            TraceKind::SendEvent => "send",
            TraceKind::RaiseEvent => "raise",
            TraceKind::AnnounceEvent => "announce",
            TraceKind::DequeueEvent => "dequeue",
            TraceKind::ReceiveEvent => "receive",
            TraceKind::GotoState => "goto",
            TraceKind::Halted => "halt",
            // Error messages say what kind of error they are.
            TraceKind::AssertionFailed
            | TraceKind::UnhandledEvent
            | TraceKind::LivenessViolation
            | TraceKind::Error => "ERROR",
        };
        write!(
            f,
            "<{seq}> {machine}#{id}({state}) {kind} {detail}",
            seq = self.seq,
            machine = self.machine,
            id = self.machine_id,
            state = self.state,
            kind = kind_str,
            detail = self.detail,
        )
    }
}

/// In-flight trace recorder. Always active, captures all events.
#[derive(Debug, Clone)]
pub struct Tracer {
    events: Vec<TraceEvent>,
    seq: usize,
}

impl Default for Tracer {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracer {
    pub fn new() -> Self {
        Self {
            events: Vec::new(),
            seq: 0,
        }
    }

    pub fn record(
        &mut self,
        kind: TraceKind,
        machine: &str,
        machine_id: usize,
        state: &str,
        detail: impl Into<String>,
    ) {
        self.seq += 1;
        self.events.push(TraceEvent {
            seq: self.seq,
            kind,
            machine: machine.to_string(),
            machine_id,
            state: state.to_string(),
            detail: detail.into(),
        });
    }

    /// Get all trace events.
    pub fn events(&self) -> &[TraceEvent] {
        &self.events
    }

    /// Format the full trace as strings.
    pub fn to_strings(&self) -> Vec<String> {
        self.events.iter().map(|e| e.to_string()).collect()
    }
}

/// One nondeterministic decision of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// The machine that runs next.
    Machine(usize),
    /// A `$` or `$$` value.
    Bool(bool),
    /// A `choose` index.
    Int(usize),
}

/// The choices of one run plus the settings needed to repeat it, saved as a
/// `.prun` file when a bug is found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Schedule {
    /// The test case the run checked.
    pub test: Option<String>,
    /// Step limit of the run.
    pub max_steps: Option<usize>,
    /// Whether other machines could run inside handlers, at sends and `new`.
    pub preemptive: bool,
    /// Whether hot monitors were checked for liveness during the run.
    pub fair: bool,
    pub choices: Vec<Choice>,
}

const SCHEDULE_HEADER: &str =
    "# Party schedule (.prun). Replay with: party verify <project> --replay <file>";

impl Schedule {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse the text form written by `Display`.
    pub fn parse(input: &str) -> Result<Self, String> {
        let mut schedule = Schedule::new();
        let mut in_choices = false;
        for line in input.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if in_choices {
                for token in line.split_whitespace() {
                    schedule.choices.push(parse_choice(token)?);
                }
                continue;
            }
            let (key, value) = line
                .split_once(':')
                .ok_or_else(|| format!("unexpected line in schedule: '{line}'"))?;
            let value = value.trim();
            match key.trim() {
                "test" => schedule.test = Some(value.to_string()),
                "max-steps" => {
                    schedule.max_steps = Some(
                        value
                            .parse()
                            .map_err(|e| format!("bad max-steps '{value}': {e}"))?,
                    )
                }
                "preemptive" => schedule.preemptive = parse_bool(value)?,
                "fair" => schedule.fair = parse_bool(value)?,
                "choices" => {
                    in_choices = true;
                    for token in value.split_whitespace() {
                        schedule.choices.push(parse_choice(token)?);
                    }
                }
                other => return Err(format!("unknown schedule field '{other}'")),
            }
        }
        if !in_choices {
            return Err("not a Party schedule: no 'choices:' section".to_string());
        }
        Ok(schedule)
    }

    /// Save to a .prun file.
    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        std::fs::write(path, self.to_string())
            .map_err(|e| format!("failed to write {}: {e}", path.display()))
    }

    /// Load from a .prun file.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        Self::parse(&content).map_err(|e| format!("{}: {e}", path.display()))
    }
}

impl fmt::Display for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{SCHEDULE_HEADER}")?;
        if let Some(test) = &self.test {
            writeln!(f, "test: {test}")?;
        }
        if let Some(max_steps) = self.max_steps {
            writeln!(f, "max-steps: {max_steps}")?;
        }
        writeln!(f, "preemptive: {}", self.preemptive)?;
        writeln!(f, "fair: {}", self.fair)?;
        writeln!(
            f,
            "# m<id>: machine to run, t/f: boolean, i<n>: choose index"
        )?;
        writeln!(f, "choices:")?;
        for line in self.choices.chunks(32) {
            let tokens: Vec<String> = line
                .iter()
                .map(|c| match c {
                    Choice::Machine(id) => format!("m{id}"),
                    Choice::Bool(true) => "t".to_string(),
                    Choice::Bool(false) => "f".to_string(),
                    Choice::Int(i) => format!("i{i}"),
                })
                .collect();
            writeln!(f, "{}", tokens.join(" "))?;
        }
        Ok(())
    }
}

fn parse_bool(value: &str) -> Result<bool, String> {
    value
        .parse()
        .map_err(|_| format!("expected true or false, got '{value}'"))
}

fn parse_choice(token: &str) -> Result<Choice, String> {
    let bad = || format!("bad choice '{token}'");
    match token {
        "t" => Ok(Choice::Bool(true)),
        "f" => Ok(Choice::Bool(false)),
        _ => {
            if let Some(id) = token.strip_prefix('m') {
                id.parse().map(Choice::Machine).map_err(|_| bad())
            } else if let Some(i) = token.strip_prefix('i') {
                i.parse().map(Choice::Int).map_err(|_| bad())
            } else {
                Err(bad())
            }
        }
    }
}
