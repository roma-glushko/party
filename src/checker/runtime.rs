//! Executes one run of a P test case: spec monitors, machine instances with
//! their event queues and handlers, and the scheduling loop that interleaves
//! them.
//!
//! Every nondeterministic decision (which machine runs, `$`, `$$`, `choose`)
//! goes through a `Chooser` and is recorded, so a run can be replayed exactly.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use log::debug;

use crate::compiler::SourceFile;
use crate::compiler::ast::*;
use crate::compiler::errors::offset_to_line_col;
use crate::compiler::formatter::format_expr;
use crate::compiler::token::Span;

use super::coverage::Coverage;
use super::program::ProgramIndex;
use super::scheduler::{Chooser, Replay};
use super::testcase::TestCase;
use super::trace::{Choice, Schedule, TraceKind, Tracer};
use super::value::{OrderedFloat, PValue};

/// Default bound on scheduling steps per run.
pub const DEFAULT_MAX_STEPS: usize = 3000;
/// Raised events and transitions a machine may chain without reaching a
/// scheduling step before the chain is reported as an infinite loop.
const ATOMIC_CHAIN_LIMIT: usize = 100_000;
/// Iterations a `while` loop may run without reaching a scheduling step
/// before it is reported as infinite.
const LOOP_ITERATION_LIMIT: usize = 1_000_000;
/// Largest argument `choose` accepts.
const CHOOSE_LIMIT: i64 = 10_000;

/// A bug found by a run.
#[derive(Debug, Clone)]
pub struct CheckError {
    pub message: String,
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

/// Why a run ended before the program finished, without a verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutShort {
    /// The run took the maximum number of scheduling steps.
    StepLimit,
    /// A machine waits in a `receive` that only a machine whose handler is
    /// suspended further down the stack could satisfy (`stuck_in_receive`).
    Stalled,
}

/// Why execution of the current handler stopped early.
enum Interrupt {
    /// A property violation or runtime error.
    Bug(TraceKind, String),
    /// The run ends without a verdict.
    Abort(CutShort),
    /// `raise`: ends the handler; the machine handles the event next.
    Raise(String, Option<PValue>),
    /// `goto`: ends the handler; the machine moves to the state next.
    Goto(String, Option<PValue>),
}

type Exec<T> = Result<T, Interrupt>;

fn bug<T>(message: impl Into<String>) -> Exec<T> {
    Err(Interrupt::Bug(TraceKind::Error, message.into()))
}

/// Local control flow of a statement.
enum Flow {
    Normal,
    Return(Option<PValue>),
    Break,
    Continue,
}

/// An event in a queue, or raised.
type Event = (String, Option<PValue>);

struct Instance {
    machine: String,
    state: String,
    fields: HashMap<String, PValue>,
    queue: VecDeque<Event>,
    /// The start state's entry payload until the machine first runs.
    init: Option<Option<PValue>>,
    halted: bool,
    /// `halt` arrived in a `receive` without a case for it: the machine
    /// halts once the current handler finishes.
    halt_pending: bool,
    /// The events a `receive` of this machine is blocked on.
    awaiting: Option<Vec<String>>,
    is_spec: bool,
    /// Scheduling steps spent in hot states since the last cold state.
    temperature: usize,
}

/// Variables of the function or handler being executed.
struct Frame {
    id: usize,
    locals: HashMap<String, PValue>,
    /// Machine fields are in scope (not inside global functions).
    fields: bool,
}

/// How a run makes its choices and how far it goes.
pub struct RunOptions {
    pub max_steps: usize,
    pub chooser: Chooser,
    /// Let other machines run at the scheduling points inside a handler
    /// (each `send` and `new`), as upstream P does. Off, every handler runs
    /// to completion before another machine takes a step.
    pub preemptive: bool,
    /// Source files, numbered as `Span::file` numbers them, for locations in
    /// assertion messages. Empty when the sources are not known.
    pub files: Arc<[SourceFile]>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            max_steps: DEFAULT_MAX_STEPS,
            chooser: Chooser::random(rand::make_rng(), None),
            preemptive: false,
            files: Arc::new([]),
        }
    }
}

pub struct Runtime {
    index: Arc<ProgramIndex>,
    test: Option<TestCase>,
    globals: HashMap<String, PValue>,
    instances: Vec<Instance>,
    /// Machines (and monitors) whose handlers are on the call stack, innermost
    /// last. They cannot be scheduled until their handlers finish.
    running: Vec<usize>,
    chooser: Chooser,
    choices: Vec<Choice>,
    fair: bool,
    preemptive: bool,
    steps: usize,
    max_steps: usize,
    /// Raised events and transitions since the last scheduling step.
    chain: usize,
    /// Why the run ended before the program finished, if it did.
    cut_short: Option<CutShort>,
    files: Arc<[SourceFile]>,
    pub tracer: Tracer,
    pub coverage: Coverage,
}

impl Runtime {
    /// A random run of the program's default test: machine `Main` with every
    /// spec monitor attached.
    pub fn new(programs: &[Program]) -> Self {
        let index = Arc::new(ProgramIndex::new(programs));
        let test = TestCase::default_for(&index);
        Self::build(index, test, RunOptions::default())
    }

    /// A run of `test` with the given options.
    pub fn with_test(index: Arc<ProgramIndex>, test: TestCase, options: RunOptions) -> Self {
        Self::build(index, Some(test), options)
    }

    fn build(index: Arc<ProgramIndex>, test: Option<TestCase>, options: RunOptions) -> Self {
        let mut rt = Runtime {
            globals: HashMap::new(),
            instances: Vec::new(),
            running: Vec::new(),
            fair: options.chooser.is_fair(),
            chooser: options.chooser,
            choices: Vec::new(),
            preemptive: options.preemptive,
            steps: 0,
            max_steps: options.max_steps,
            chain: 0,
            cut_short: None,
            files: options.files,
            tracer: Tracer::new(),
            coverage: Coverage::default(),
            index,
            test,
        };
        for (name, ty) in &rt.index.global_params {
            let assigned = rt
                .test
                .as_ref()
                .and_then(|t| t.params.iter().find(|(p, _)| p == name))
                .map(|(_, v)| v.clone());
            let value = assigned.unwrap_or_else(|| rt.default_value(ty));
            rt.globals.insert(name.clone(), value);
        }
        rt
    }

    /// Replay `schedule` instead of making new choices.
    pub fn set_schedule(&mut self, schedule: Schedule) {
        if let Some(max_steps) = schedule.max_steps {
            self.max_steps = max_steps;
        }
        self.preemptive = schedule.preemptive;
        self.fair = schedule.fair;
        self.chooser = Chooser::Replay(Replay::new(schedule.choices));
    }

    /// The choices this run made, to save and replay.
    pub fn get_schedule(&self) -> Schedule {
        Schedule {
            test: self.test.as_ref().map(|t| t.name.clone()),
            max_steps: Some(self.max_steps),
            preemptive: self.preemptive,
            fair: self.fair,
            choices: self.choices.clone(),
        }
    }

    /// Whether a replayed run asked for choices its schedule does not match.
    pub fn replay_diverged(&self) -> bool {
        matches!(&self.chooser, Chooser::Replay(r) if r.diverged)
    }

    /// Why the run stopped before the program finished, if it did.
    pub fn cut_short(&self) -> Option<CutShort> {
        self.cut_short
    }

    /// The chooser, to carry the state of a systematic strategy into the
    /// next run.
    pub fn into_chooser(self) -> Chooser {
        self.chooser
    }

    pub fn get_trace(&self) -> Vec<String> {
        self.tracer.to_strings()
    }

    /// Run the test case. `Err` describes the bug found.
    pub fn run(&mut self) -> Result<(), CheckError> {
        let Some(test) = self.test.clone() else {
            return Err(CheckError {
                message: "nothing to check: the program has no machine named 'Main'".to_string(),
            });
        };
        match self.run_test(&test) {
            Ok(()) => Ok(()),
            Err(Interrupt::Abort(reason)) => {
                self.cut_short = Some(reason);
                Ok(())
            }
            Err(Interrupt::Bug(kind, message)) => {
                let (machine, id, state) = match self.running.last() {
                    Some(&id) => {
                        let inst = &self.instances[id];
                        (inst.machine.clone(), id, inst.state.clone())
                    }
                    None => (String::new(), 0, String::new()),
                };
                self.tracer.record(kind, &machine, id, &state, &message);
                Err(CheckError { message })
            }
            Err(Interrupt::Raise(event, _)) => Err(CheckError {
                message: format!("event '{event}' raised outside of a handler"),
            }),
            Err(Interrupt::Goto(state, _)) => Err(CheckError {
                message: format!("goto '{state}' outside of a handler"),
            }),
        }
    }

    fn run_test(&mut self, test: &TestCase) -> Exec<()> {
        // Monitors exist before any machine runs, so they observe every event.
        for monitor in &test.monitors {
            let id = self.create_instance(monitor, true, None)?;
            self.in_handler(id, |rt| rt.start(id))?;
        }
        self.create_instance(&test.main, false, None)?;

        loop {
            let enabled = self.enabled_machines();
            if enabled.is_empty() {
                break;
            }
            let id = self.choose_machine(&enabled);
            self.count_step()?;
            self.in_handler(id, |rt| rt.step_machine(id))?;
        }

        // The program terminated: monitors must not wait for anything.
        for inst in &self.instances {
            if inst.is_spec && self.temperature_of(inst) == Some(Temperature::Hot) {
                return Err(Interrupt::Bug(
                    TraceKind::LivenessViolation,
                    format!(
                        "liveness violation: monitor '{}' is in hot state '{}' at the end of the run",
                        inst.machine, inst.state
                    ),
                ));
            }
        }
        Ok(())
    }

    // ---- Scheduling ----

    /// Machines that can take a step: not halted, not running, and with a
    /// start entry pending, an event they would dequeue, or a null handler.
    fn enabled_machines(&self) -> Vec<usize> {
        (0..self.instances.len())
            .filter(|&id| !self.running.contains(&id) && self.is_enabled(id))
            .collect()
    }

    fn is_enabled(&self, id: usize) -> bool {
        let inst = &self.instances[id];
        if inst.is_spec || inst.halted {
            return false;
        }
        if inst.init.is_some() {
            return true;
        }
        let Some(state) = self.state_decl(id) else {
            return false;
        };
        inst.queue.iter().any(|(e, _)| !defers(state, e)) || handles(state, "null")
    }

    fn choose_machine(&mut self, options: &[usize]) -> usize {
        if options.len() == 1 {
            return options[0];
        }
        let id = self.chooser.machine(options);
        self.choices.push(Choice::Machine(id));
        id
    }

    /// `$` (unfair) or `$$` (fair).
    fn choose_bool(&mut self, fair: bool) -> Exec<bool> {
        self.count_step()?;
        let b = self.chooser.boolean(fair);
        self.choices.push(Choice::Bool(b));
        Ok(b)
    }

    fn choose_index(&mut self, n: usize) -> Exec<usize> {
        self.count_step()?;
        if n == 1 {
            return Ok(0);
        }
        let i = self.chooser.index(n);
        self.choices.push(Choice::Int(i));
        Ok(i)
    }

    /// Accounts for one scheduling step, as upstream P counts them: choosing
    /// the machine that runs next, and every send, `new` and nondeterministic
    /// choice. Enforces the step limit and, in fair runs, the liveness
    /// temperature of hot monitors.
    fn count_step(&mut self) -> Exec<()> {
        if self.steps >= self.max_steps {
            return Err(Interrupt::Abort(CutShort::StepLimit));
        }
        self.steps += 1;
        self.chain = 0;
        if !self.fair {
            return Ok(());
        }
        // As upstream P: a monitor hot for half of the step bound is unlikely
        // to cool down later in the run.
        let threshold = self.max_steps / 2;
        for id in 0..self.instances.len() {
            let inst = &self.instances[id];
            if !inst.is_spec || self.temperature_of(inst) != Some(Temperature::Hot) {
                continue;
            }
            let inst = &mut self.instances[id];
            inst.temperature += 1;
            if inst.temperature > threshold {
                return Err(Interrupt::Bug(
                    TraceKind::LivenessViolation,
                    format!(
                        "liveness violation: monitor '{}' stayed in hot state '{}' for more than {threshold} steps",
                        inst.machine, inst.state
                    ),
                ));
            }
        }
        Ok(())
    }

    fn temperature_of(&self, inst: &Instance) -> Option<Temperature> {
        self.index
            .machine(&inst.machine)?
            .body
            .states
            .iter()
            .find(|s| s.name == inst.state)?
            .temperature
    }

    /// Runs `f` with machine `id` marked as running.
    fn in_handler<T>(&mut self, id: usize, f: impl FnOnce(&mut Self) -> Exec<T>) -> Exec<T> {
        self.running.push(id);
        let result = f(self);
        // A bug leaves the stack in place so the report can name the machine.
        if !matches!(result, Err(Interrupt::Bug(..))) {
            self.running.pop();
        }
        result
    }

    /// The scheduling point inside `id`'s handler right before a send or a
    /// `new`, where upstream P has it. In preemptive runs, other machines may
    /// take steps before it continues, each choice as likely as continuing.
    /// Machines whose handlers are suspended further down the stack wait
    /// until this one finishes.
    fn scheduling_point(&mut self, id: usize) -> Exec<()> {
        if !self.preemptive {
            return self.count_step();
        }
        loop {
            let mut options = vec![id];
            options.extend(self.enabled_machines());
            let pick = self.choose_machine(&options);
            self.count_step()?;
            if pick == id {
                return Ok(());
            }
            self.in_handler(pick, |rt| rt.step_machine(pick))?;
        }
    }

    // ---- Machines ----

    fn create_instance(
        &mut self,
        name: &str,
        is_spec: bool,
        payload: Option<PValue>,
    ) -> Exec<usize> {
        let index = Arc::clone(&self.index);
        let machine_name = if index.machine(name).is_some() {
            name.to_string()
        } else if let Some(bound) = self.test.as_ref().and_then(|t| t.bindings.get(name)) {
            bound.clone()
        } else {
            return bug(format!("cannot create '{name}': no machine implements it"));
        };
        let Some(machine) = index.machine(&machine_name) else {
            return bug(format!(
                "cannot create '{name}': machine '{machine_name}' is not declared"
            ));
        };
        let Some(start) = machine.body.states.iter().find(|s| s.is_start) else {
            return bug(format!("machine '{machine_name}' has no start state"));
        };

        let mut fields = HashMap::new();
        for var in &machine.body.vars {
            let default = self.default_value(&var.ty);
            for name in &var.names {
                fields.insert(name.clone(), default.clone());
            }
        }
        let id = self.instances.len();
        debug!("create {machine_name}#{id} in {}", start.name);
        self.tracer.record(
            TraceKind::CreateMachine,
            &machine_name,
            id,
            &start.name,
            format!("new {machine_name}"),
        );
        self.instances.push(Instance {
            machine: machine_name,
            state: start.name.clone(),
            fields,
            queue: VecDeque::new(),
            init: Some(payload),
            halted: false,
            halt_pending: false,
            awaiting: None,
            is_spec,
            temperature: 0,
        });
        Ok(id)
    }

    fn state_decl(&self, id: usize) -> Option<&StateDecl> {
        state_in(&self.index, &self.instances[id])
    }

    /// One scheduling step of a machine: its start entry, or the next event.
    fn step_machine(&mut self, id: usize) -> Exec<()> {
        if self.instances[id].halted {
            return Ok(());
        }
        if self.instances[id].init.is_some() {
            return self.start(id);
        }
        let Some((event, payload)) = self.dequeue(id) else {
            return Ok(());
        };
        let inst = &self.instances[id];
        self.tracer.record(
            TraceKind::DequeueEvent,
            &inst.machine,
            id,
            &inst.state,
            event.clone(),
        );
        self.handle_event(id, event, payload)
    }

    /// Runs the start state's entry.
    fn start(&mut self, id: usize) -> Exec<()> {
        let payload = self.instances[id].init.take().flatten();
        let next = match self.enter_state(id, payload)? {
            Entered::Done => None,
            Entered::Raised(event) => Some(event),
            Entered::Goto(target, payload) => self.transition(id, target, None, payload)?,
        };
        self.handle_chain(id, next)
    }

    /// The first event the machine would handle: ignored events before it are
    /// dropped and deferred ones stay queued. Without one, a null event if
    /// the state has a null handler.
    fn dequeue(&mut self, id: usize) -> Option<Event> {
        let index = Arc::clone(&self.index);
        let state = state_in(&index, &self.instances[id])?;
        let queue = &mut self.instances[id].queue;
        let mut pos = 0;
        while pos < queue.len() {
            let name = &queue[pos].0;
            if ignores(state, name) {
                queue.remove(pos);
            } else if defers(state, name) {
                pos += 1;
            } else {
                return queue.remove(pos);
            }
        }
        handles(state, "null").then(|| ("null".to_string(), None))
    }

    /// Handles an event, then any events raised while handling it.
    fn handle_event(&mut self, id: usize, event: String, payload: Option<PValue>) -> Exec<()> {
        self.handle_chain(id, Some((event, payload)))
    }

    fn handle_chain(&mut self, id: usize, mut next: Option<Event>) -> Exec<()> {
        let index = Arc::clone(&self.index);
        while let Some((event, payload)) = next.take() {
            if self.instances[id].halted {
                break;
            }
            self.extend_chain(id)?;
            let Some(state) = state_in(&index, &self.instances[id]) else {
                let inst = &self.instances[id];
                return bug(format!(
                    "state '{}' of machine '{}' is not declared",
                    inst.state, inst.machine
                ));
            };

            let handler = find_handler(state, &event);
            if let Some(Handler::Do(_) | Handler::Goto(_)) = handler {
                let inst = &self.instances[id];
                self.coverage.handle(&inst.machine, &inst.state, &event);
            }
            match handler {
                Some(Handler::Do(on)) => {
                    let result = match (&on.anon_handler, &on.fun_name) {
                        (Some(h), _) => self.run_anon(id, h, payload),
                        (None, Some(name)) => self.call_named(id, name, payload),
                        (None, None) => Ok(()),
                    };
                    next = self.after_handler(id, result)?;
                }
                Some(Handler::Goto(on)) => {
                    next = self.goto_with(id, on, payload)?;
                }
                Some(Handler::Ignore) => {}
                None if event == "halt" => self.halt(id),
                None => {
                    let inst = &self.instances[id];
                    let message = if inst.is_spec {
                        format!(
                            "monitor '{}' received event '{event}' that cannot be handled in state '{}'",
                            inst.machine, inst.state
                        )
                    } else {
                        format!(
                            "unhandled event '{event}' in state '{}' of machine '{}'",
                            inst.state, inst.machine
                        )
                    };
                    return Err(Interrupt::Bug(TraceKind::UnhandledEvent, message));
                }
            }
        }
        Ok(())
    }

    /// Turns the outcome of a handler into the next event to handle,
    /// performing a `goto` (and the chain of transitions it starts).
    fn after_handler(&mut self, id: usize, result: Exec<()>) -> Exec<Option<Event>> {
        match result {
            Ok(()) => Ok(None),
            Err(Interrupt::Raise(event, payload)) => {
                self.trace_raise(id, &event);
                Ok(Some((event, payload)))
            }
            Err(Interrupt::Goto(target, payload)) => self.transition(id, target, None, payload),
            Err(other) => Err(other),
        }
    }

    fn goto_with(
        &mut self,
        id: usize,
        on: &OnEventGotoState,
        payload: Option<PValue>,
    ) -> Exec<Option<Event>> {
        let with = match (&on.with_anon_handler, &on.with_fun_name) {
            (Some(h), _) => Some(WithHandler::Anon(h)),
            (None, Some(name)) => Some(WithHandler::Named(name)),
            (None, None) => None,
        };
        self.transition(id, on.target.clone(), with, payload)
    }

    /// Leaves the current state (exit handler, then the transition's `with`
    /// handler) and enters `target`, following further `goto`s.
    fn transition(
        &mut self,
        id: usize,
        mut target: String,
        mut with: Option<WithHandler>,
        mut payload: Option<PValue>,
    ) -> Exec<Option<Event>> {
        loop {
            self.extend_chain(id)?;
            self.exit_state(id)?;
            if let Some(handler) = with.take() {
                let result = match handler {
                    WithHandler::Anon(h) => self.run_anon(id, h, payload.clone()),
                    WithHandler::Named(name) => self.call_named(id, name, payload.clone()),
                };
                self.only_halt(id, result, "transition handler")?;
            }
            if self.instances[id].halted {
                return Ok(None);
            }

            let inst = &self.instances[id];
            debug!("{}#{id}: {} -> {target}", inst.machine, inst.state);
            self.tracer.record(
                TraceKind::StateTransition,
                &inst.machine,
                id,
                &inst.state,
                target.clone(),
            );
            if self.state_exists(id, &target) {
                self.instances[id].state = target.clone();
            } else {
                return bug(format!(
                    "goto to unknown state '{target}' in machine '{}'",
                    self.instances[id].machine
                ));
            }
            if self.instances[id].is_spec
                && self.state_decl(id).and_then(|s| s.temperature) == Some(Temperature::Cold)
            {
                self.instances[id].temperature = 0;
            }

            match self.enter_state(id, payload.take())? {
                Entered::Done => return Ok(None),
                Entered::Raised(event) => return Ok(Some(event)),
                Entered::Goto(next, next_payload) => {
                    target = next;
                    payload = next_payload;
                }
            }
        }
    }

    fn state_exists(&self, id: usize, state: &str) -> bool {
        self.index
            .machine(&self.instances[id].machine)
            .is_some_and(|m| m.body.states.iter().any(|s| s.name == state))
    }

    /// Runs the current state's entry handler.
    fn enter_state(&mut self, id: usize, payload: Option<PValue>) -> Exec<Entered> {
        let inst = &self.instances[id];
        self.coverage.enter(&inst.machine, &inst.state);
        let index = Arc::clone(&self.index);
        let entry = state_in(&index, &self.instances[id]).and_then(|s| {
            s.items.iter().find_map(|item| match item {
                StateBodyItem::Entry(e) => Some(e),
                _ => None,
            })
        });
        let result = match entry {
            Some(EntryExit {
                anon_handler: Some(h),
                ..
            }) => self.run_anon(id, h, payload),
            Some(EntryExit {
                fun_name: Some(name),
                ..
            }) => self.call_named(id, name, payload),
            _ => Ok(()),
        };
        match result {
            Ok(()) => Ok(Entered::Done),
            Err(Interrupt::Raise(event, p)) => {
                self.trace_raise(id, &event);
                Ok(Entered::Raised((event, p)))
            }
            Err(Interrupt::Goto(target, p)) => Ok(Entered::Goto(target, p)),
            Err(other) => Err(other),
        }
    }

    fn exit_state(&mut self, id: usize) -> Exec<()> {
        let index = Arc::clone(&self.index);
        let exit = state_in(&index, &self.instances[id]).and_then(|s| {
            s.items.iter().find_map(|item| match item {
                StateBodyItem::Exit(e) => Some(e),
                _ => None,
            })
        });
        let result = match exit {
            Some(EntryExit {
                anon_handler: Some(h),
                ..
            }) => self.run_anon(id, h, None),
            Some(EntryExit {
                fun_name: Some(name),
                ..
            }) => self.call_named(id, name, None),
            _ => Ok(()),
        };
        self.only_halt(id, result, "exit handler")
    }

    /// Exit and transition handlers may halt the machine but not raise
    /// other events or change state.
    fn only_halt(&mut self, id: usize, result: Exec<()>, what: &str) -> Exec<()> {
        match result {
            Err(Interrupt::Raise(event, _)) if event == "halt" => {
                self.halt(id);
                Ok(())
            }
            Err(Interrupt::Raise(event, _)) => bug(format!("{what} raised event '{event}'")),
            Err(Interrupt::Goto(target, _)) => bug(format!("{what} performed goto '{target}'")),
            other => other,
        }
    }

    /// Counts a raised event or transition. A machine that keeps raising or
    /// changing state without reaching a scheduling step would run forever.
    fn extend_chain(&mut self, id: usize) -> Exec<()> {
        self.chain += 1;
        if self.chain > ATOMIC_CHAIN_LIMIT {
            let inst = &self.instances[id];
            return Err(Interrupt::Bug(
                TraceKind::LivenessViolation,
                format!(
                    "infinite loop: machine '{}' raised events or changed state {ATOMIC_CHAIN_LIMIT} times \
                     without waiting for an event (in state '{}')",
                    inst.machine, inst.state
                ),
            ));
        }
        Ok(())
    }

    fn halt(&mut self, id: usize) {
        let inst = &mut self.instances[id];
        inst.halted = true;
        inst.queue.clear();
        self.tracer
            .record(TraceKind::Halted, &inst.machine, id, &inst.state, "halted");
    }

    fn trace_raise(&mut self, id: usize, event: &str) {
        let inst = &self.instances[id];
        self.tracer
            .record(TraceKind::RaiseEvent, &inst.machine, id, &inst.state, event);
    }

    // ---- Handlers and functions ----

    fn run_anon(
        &mut self,
        id: usize,
        handler: &AnonEventHandler,
        payload: Option<PValue>,
    ) -> Exec<()> {
        let mut frame = Frame {
            id,
            locals: HashMap::new(),
            fields: true,
        };
        if let Some(param) = &handler.param {
            frame
                .locals
                .insert(param.name.clone(), payload.unwrap_or(PValue::Null));
        }
        let result = self
            .exec_function_body(&mut frame, &handler.body)
            .map(|_| ());
        self.finish_handler(id, result)
    }

    /// Runs a named handler function with the event payload as its argument.
    fn call_named(&mut self, id: usize, name: &str, payload: Option<PValue>) -> Exec<()> {
        let index = Arc::clone(&self.index);
        let (fun, in_machine) = find_function(&index, &self.instances[id].machine, name)?;
        // A handler function without a parameter ignores the payload.
        let args = if fun.params.is_empty() {
            Vec::new()
        } else {
            payload.into_iter().collect()
        };
        let result = self.call(id, fun, in_machine, args).map(|_| ());
        self.finish_handler(id, result)
    }

    /// As in upstream P, a `halt` that a `receive` took without a case for it
    /// is raised once the handler ends, replacing how the handler ended.
    fn finish_handler(&mut self, id: usize, result: Exec<()>) -> Exec<()> {
        if matches!(result, Err(Interrupt::Bug(..) | Interrupt::Abort(_))) {
            return result;
        }
        if std::mem::take(&mut self.instances[id].halt_pending) {
            return Err(Interrupt::Raise("halt".to_string(), None));
        }
        result
    }

    fn call(
        &mut self,
        id: usize,
        fun: &FunDecl,
        in_machine: bool,
        args: Vec<PValue>,
    ) -> Exec<Option<PValue>> {
        let Some(body) = &fun.body else {
            return bug(format!(
                "foreign function '{}' cannot be executed: Party does not run foreign code",
                fun.name
            ));
        };
        if args.len() != fun.params.len() {
            return bug(format!(
                "function '{}' expects {} arguments, got {}",
                fun.name,
                fun.params.len(),
                args.len()
            ));
        }
        let mut frame = Frame {
            id,
            locals: fun
                .params
                .iter()
                .map(|p| p.name.clone())
                .zip(args)
                .collect(),
            fields: in_machine,
        };
        match self.exec_function_body(&mut frame, body)? {
            Flow::Return(value) => Ok(value),
            _ => Ok(None),
        }
    }

    fn exec_function_body(&mut self, frame: &mut Frame, body: &FunctionBody) -> Exec<Flow> {
        for var in &body.var_decls {
            let default = self.default_value(&var.ty);
            for name in &var.names {
                frame.locals.insert(name.clone(), default.clone());
            }
        }
        for stmt in &body.stmts {
            match self.exec_stmt(frame, stmt)? {
                Flow::Normal => {}
                flow => return Ok(flow),
            }
        }
        Ok(Flow::Normal)
    }

    // ---- Statements ----

    fn exec_stmt(&mut self, f: &mut Frame, stmt: &Stmt) -> Exec<Flow> {
        match stmt {
            Stmt::Compound(stmts, _) => {
                for s in stmts {
                    match self.exec_stmt(f, s)? {
                        Flow::Normal => {}
                        flow => return Ok(flow),
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::Assert {
                expr,
                message,
                span,
            } => {
                if self.eval_bool(f, expr, "assert")? {
                    return Ok(Flow::Normal);
                }
                let text = match message {
                    Some(m) => self.eval(f, m)?.to_string(),
                    None => self.describe(expr, *span),
                };
                Err(Interrupt::Bug(
                    TraceKind::AssertionFailed,
                    format!("Assertion failed: {text}"),
                ))
            }
            // `assume` only constrains the PVerifier backend.
            Stmt::Assume { .. } => Ok(Flow::Normal),
            Stmt::Print { message, .. } => {
                let value = self.eval(f, message)?;
                debug!("[print] {value}");
                Ok(Flow::Normal)
            }
            Stmt::Return { value, .. } => {
                let value = match value {
                    Some(v) => Some(self.eval(f, v)?),
                    None => None,
                };
                Ok(Flow::Return(value))
            }
            Stmt::Break(_) => Ok(Flow::Break),
            Stmt::Continue(_) => Ok(Flow::Continue),
            Stmt::Assign { lvalue, rvalue, .. } => {
                let value = self.eval(f, rvalue)?;
                self.assign(f, lvalue, value)?;
                Ok(Flow::Normal)
            }
            Stmt::Insert {
                lvalue,
                index,
                value,
                ..
            } => {
                let key = self.eval(f, index)?;
                let value = self.eval(f, value)?;
                let mut target = self.read_lvalue(f, lvalue)?;
                match &mut target {
                    PValue::Seq(seq) => {
                        let i = seq_index(&key, seq.len() + 1, "insert into")?;
                        seq.insert(i, value);
                    }
                    PValue::Map(map) => {
                        if map.contains_key(&key) {
                            return bug(format!("key {key} is already in the map"));
                        }
                        map.insert(key, value);
                    }
                    other => return bug(format!("cannot insert into {other}")),
                }
                self.assign(f, lvalue, target)?;
                Ok(Flow::Normal)
            }
            Stmt::AddToSet { lvalue, value, .. } => {
                let value = self.eval(f, value)?;
                let mut target = self.read_lvalue(f, lvalue)?;
                match &mut target {
                    PValue::Set(set) => {
                        if let Err(pos) = set.binary_search(&value) {
                            set.insert(pos, value);
                        }
                    }
                    other => return bug(format!("cannot add an element to {other}")),
                }
                self.assign(f, lvalue, target)?;
                Ok(Flow::Normal)
            }
            Stmt::Remove { lvalue, key, .. } => {
                let key = self.eval(f, key)?;
                let mut target = self.read_lvalue(f, lvalue)?;
                match &mut target {
                    PValue::Seq(seq) => {
                        let i = seq_index(&key, seq.len(), "remove from")?;
                        seq.remove(i);
                    }
                    // Removing an absent key or element does nothing, as in upstream P.
                    PValue::Map(map) => {
                        map.remove(&key);
                    }
                    PValue::Set(set) => set.retain(|v| v != &key),
                    other => return bug(format!("cannot remove from {other}")),
                }
                self.assign(f, lvalue, target)?;
                Ok(Flow::Normal)
            }
            Stmt::While { cond, body, .. } => {
                // A loop that reaches scheduling steps ends at the step limit;
                // one that never does would run forever.
                let mut iterations = 0;
                let mut last_step = self.steps;
                while self.eval_bool(f, cond, "while")? {
                    if self.steps != last_step {
                        last_step = self.steps;
                        iterations = 0;
                    }
                    iterations += 1;
                    if iterations > LOOP_ITERATION_LIMIT {
                        return Err(Interrupt::Bug(
                            TraceKind::LivenessViolation,
                            format!(
                                "infinite loop: while loop ran {LOOP_ITERATION_LIMIT} iterations without \
                                 sending, creating a machine or making a choice"
                            ),
                        ));
                    }
                    match self.exec_stmt(f, body)? {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        flow @ Flow::Return(_) => return Ok(flow),
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::Foreach {
                item,
                collection,
                body,
                ..
            } => {
                let items = match self.eval(f, collection)? {
                    PValue::Seq(items) | PValue::Set(items) => items,
                    PValue::Map(map) => map.into_keys().collect(),
                    other => return bug(format!("cannot iterate over {other}")),
                };
                for value in items {
                    self.set_var(f, item, value)?;
                    match self.exec_stmt(f, body)? {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        flow @ Flow::Return(_) => return Ok(flow),
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                if self.eval_bool(f, cond, "if")? {
                    self.exec_stmt(f, then_branch)
                } else if let Some(else_branch) = else_branch {
                    self.exec_stmt(f, else_branch)
                } else {
                    Ok(Flow::Normal)
                }
            }
            Stmt::CtorStmt {
                interface, args, ..
            } => {
                let payload = self.eval_payload(f, args)?;
                self.new_machine(f.id, interface, payload)?;
                Ok(Flow::Normal)
            }
            Stmt::FunCall { name, args, .. } => {
                self.eval_call(f, name, args)?;
                Ok(Flow::Normal)
            }
            Stmt::Raise { event, args, .. } => {
                let event = self.eval_event(f, event)?;
                let payload = self.eval_payload(f, args)?;
                Err(Interrupt::Raise(event, payload))
            }
            Stmt::Send {
                target,
                event,
                args,
                ..
            } => {
                let target = match self.eval(f, target)? {
                    PValue::MachineRef(id) if id < self.instances.len() => id,
                    PValue::Null => return bug("send to a null machine"),
                    other => return bug(format!("send target {other} is not a machine")),
                };
                let event = self.eval_event(f, event)?;
                let payload = self.eval_payload(f, args)?;
                self.scheduling_point(f.id)?;
                self.send(f.id, target, event, payload)?;
                Ok(Flow::Normal)
            }
            Stmt::Announce { event, args, .. } => {
                let event = self.eval_event(f, event)?;
                let payload = self.eval_payload(f, args)?;
                let inst = &self.instances[f.id];
                self.tracer.record(
                    TraceKind::AnnounceEvent,
                    &inst.machine,
                    f.id,
                    &inst.state,
                    event.clone(),
                );
                self.notify_monitors(&event, &payload)?;
                Ok(Flow::Normal)
            }
            Stmt::Goto { state, payload, .. } => {
                let payload = self.eval_payload(f, payload)?;
                Err(Interrupt::Goto(state.clone(), payload))
            }
            Stmt::Receive { cases, .. } => self.receive(f, cases),
            Stmt::NoStmt(_) => Ok(Flow::Normal),
        }
    }

    fn send(
        &mut self,
        sender: usize,
        target: usize,
        event: String,
        payload: Option<PValue>,
    ) -> Exec<()> {
        let from = &self.instances[sender];
        let to = &self.instances[target];
        debug!(
            "send {event}: {}#{sender} -> {}#{target}",
            from.machine, to.machine
        );
        self.tracer.record(
            TraceKind::SendEvent,
            &from.machine,
            sender,
            &from.state,
            format!("{event} -> {}#{target}", to.machine),
        );
        // Monitors observe a send when it happens, whether or not the
        // target ever handles the event.
        self.notify_monitors(&event, &payload)?;
        let to = &mut self.instances[target];
        if !to.halted {
            to.queue.push_back((event, payload));
        }
        Ok(())
    }

    /// Delivers an event synchronously to every monitor observing it.
    fn notify_monitors(&mut self, event: &str, payload: &Option<PValue>) -> Exec<()> {
        let index = Arc::clone(&self.index);
        for id in 0..self.instances.len() {
            let inst = &self.instances[id];
            if !inst.is_spec || inst.halted {
                continue;
            }
            let observes = index
                .machine(&inst.machine)
                .and_then(|m| m.observes.as_ref())
                .is_some_and(|events| {
                    events.iter().any(|e| {
                        e == event
                            || index
                                .event_sets
                                .get(e)
                                .is_some_and(|set| set.iter().any(|x| x == event))
                    })
                });
            if observes {
                self.in_handler(id, |rt| {
                    rt.handle_event(id, event.to_string(), payload.clone())
                })?;
            }
        }
        Ok(())
    }

    /// Blocks the handler until an event one of the cases waits for is
    /// queued, letting other machines run meanwhile. As in upstream P, a
    /// `receive` also takes `halt`; without a case for it, the machine halts
    /// once the handler ends.
    fn receive(&mut self, f: &mut Frame, cases: &[RecvCase]) -> Exec<Flow> {
        let id = f.id;
        let events: Vec<String> = cases
            .iter()
            .flat_map(|c| c.events.iter().cloned())
            .collect();
        loop {
            let queue = &mut self.instances[id].queue;
            if let Some((event, payload)) = queue
                .iter()
                .position(|(e, _)| receives(&events, e))
                .and_then(|pos| queue.remove(pos))
            {
                let inst = &self.instances[id];
                self.tracer.record(
                    TraceKind::ReceiveEvent,
                    &inst.machine,
                    id,
                    &inst.state,
                    event.clone(),
                );
                return match cases.iter().find(|c| c.events.contains(&event)) {
                    Some(case) => self.run_receive_case(f, &case.handler, payload),
                    None => {
                        self.instances[id].halt_pending = true;
                        Ok(Flow::Normal)
                    }
                };
            }

            let others = self.enabled_machines();
            if others.is_empty() {
                return Err(self.stuck_in_receive(id, &events));
            }
            let next = self.choose_machine(&others);
            self.instances[id].awaiting = Some(events.clone());
            let step = self
                .count_step()
                .and_then(|()| self.in_handler(next, |rt| rt.step_machine(next)));
            self.instances[id].awaiting = None;
            step?;
        }
    }

    /// Nothing can run while `id` waits in a `receive`. That is a deadlock
    /// unless a machine whose handler is suspended further down the stack
    /// could continue: upstream P would run it, but here it has to wait for
    /// the handlers above it, so the run ends without a verdict.
    fn stuck_in_receive(&self, id: usize, events: &[String]) -> Interrupt {
        let mut waiting = Vec::new();
        for &m in &self.running {
            let inst = &self.instances[m];
            if inst.is_spec {
                continue;
            }
            let awaited = if m == id {
                Some(events)
            } else {
                inst.awaiting.as_deref()
            };
            match awaited {
                Some(awaited) if !inst.queue.iter().any(|(e, _)| receives(awaited, e)) => {
                    waiting.push(format!(
                        "{}#{m} waits to receive {}",
                        inst.machine,
                        awaited.join(" or ")
                    ));
                }
                // Suspended at a send or `new`, or its event has arrived.
                _ => return Interrupt::Abort(CutShort::Stalled),
            }
        }
        Interrupt::Bug(
            TraceKind::Error,
            format!(
                "deadlock: {}, and no other machine can run",
                waiting.join(", ")
            ),
        )
    }

    /// Runs a receive case in the enclosing handler's scope, with the case's
    /// own parameter and locals added for its duration.
    fn run_receive_case(
        &mut self,
        f: &mut Frame,
        handler: &AnonEventHandler,
        payload: Option<PValue>,
    ) -> Exec<Flow> {
        let mut added: Vec<String> = Vec::new();
        if let Some(param) = &handler.param {
            added.push(param.name.clone());
        }
        added.extend(
            handler
                .body
                .var_decls
                .iter()
                .flat_map(|v| v.names.iter().cloned()),
        );
        let saved: Vec<(String, Option<PValue>)> = added
            .iter()
            .map(|name| (name.clone(), f.locals.remove(name)))
            .collect();
        if let Some(param) = &handler.param {
            f.locals
                .insert(param.name.clone(), payload.unwrap_or(PValue::Null));
        }
        let result = self.exec_function_body(f, &handler.body);
        for (name, value) in saved {
            match value {
                Some(v) => f.locals.insert(name, v),
                None => f.locals.remove(&name),
            };
        }
        result
    }

    /// `new` in `creator`'s handler.
    fn new_machine(
        &mut self,
        creator: usize,
        interface: &str,
        payload: Option<PValue>,
    ) -> Exec<usize> {
        self.scheduling_point(creator)?;
        self.create_instance(interface, false, payload)
    }

    // ---- Variables ----

    fn read_var(&self, f: &Frame, name: &str) -> Exec<PValue> {
        if let Some(v) = f.locals.get(name) {
            return Ok(v.clone());
        }
        if f.fields
            && let Some(v) = self.instances[f.id].fields.get(name)
        {
            return Ok(v.clone());
        }
        if let Some(v) = self.globals.get(name) {
            return Ok(v.clone());
        }
        if let Some(enum_name) = self.index.enum_elements.get(name) {
            return Ok(PValue::EnumVal(enum_name.clone(), name.to_string()));
        }
        if self.index.events.contains_key(name) || name == "halt" {
            return Ok(PValue::EventId(name.to_string()));
        }
        bug(format!("unknown identifier '{name}'"))
    }

    fn set_var(&mut self, f: &mut Frame, name: &str, value: PValue) -> Exec<()> {
        if let Some(slot) = f.locals.get_mut(name) {
            *slot = value;
            return Ok(());
        }
        if f.fields
            && let Some(slot) = self.instances[f.id].fields.get_mut(name)
        {
            *slot = value;
            return Ok(());
        }
        bug(format!("cannot assign to unknown variable '{name}'"))
    }

    fn assign(&mut self, f: &mut Frame, lvalue: &LValue, value: PValue) -> Exec<()> {
        match lvalue {
            LValue::Var(name, _) => self.set_var(f, name, value),
            LValue::NamedTupleField(base, field, _) => {
                let mut parent = self.read_lvalue(f, base)?;
                match &mut parent {
                    PValue::NamedTuple(fields) => match fields.iter_mut().find(|(n, _)| n == field)
                    {
                        Some((_, slot)) => *slot = value,
                        None => return bug(format!("named tuple has no field '{field}'")),
                    },
                    other => return bug(format!("cannot set field '{field}' of {other}")),
                }
                self.assign(f, base, parent)
            }
            LValue::TupleField(base, idx, _) => {
                let mut parent = self.read_lvalue(f, base)?;
                match &mut parent {
                    PValue::Tuple(fields) if *idx < fields.len() => fields[*idx] = value,
                    other => return bug(format!("cannot set element {idx} of {other}")),
                }
                self.assign(f, base, parent)
            }
            LValue::Index(base, index, _) => {
                let key = self.eval(f, index)?;
                let mut parent = self.read_lvalue(f, base)?;
                match &mut parent {
                    PValue::Seq(seq) => {
                        let i = seq_index(&key, seq.len(), "assign in")?;
                        seq[i] = value;
                    }
                    PValue::Map(map) => {
                        map.insert(key, value);
                    }
                    other => return bug(format!("cannot index into {other}")),
                }
                self.assign(f, base, parent)
            }
        }
    }

    fn read_lvalue(&mut self, f: &mut Frame, lvalue: &LValue) -> Exec<PValue> {
        match lvalue {
            LValue::Var(name, _) => self.read_var(f, name),
            LValue::NamedTupleField(base, field, _) => {
                let parent = self.read_lvalue(f, base)?;
                named_field(parent, field)
            }
            LValue::TupleField(base, idx, _) => {
                let parent = self.read_lvalue(f, base)?;
                tuple_element(parent, *idx)
            }
            LValue::Index(base, index, _) => {
                let key = self.eval(f, index)?;
                let parent = self.read_lvalue(f, base)?;
                index_value(parent, &key)
            }
        }
    }

    // ---- Expressions ----

    fn eval_bool(&mut self, f: &mut Frame, expr: &Expr, what: &str) -> Exec<bool> {
        match self.eval(f, expr)? {
            PValue::Bool(b) => Ok(b),
            other => bug(format!(
                "{what} condition evaluated to {other}, not a boolean"
            )),
        }
    }

    fn eval_event(&mut self, f: &mut Frame, expr: &Expr) -> Exec<String> {
        match self.eval(f, expr)? {
            PValue::EventId(name) => Ok(name),
            PValue::Null => bug("null event"),
            other => bug(format!("{other} is not an event")),
        }
    }

    /// Arguments of `new`, `send`, `raise` and `goto`: none, one value, or a
    /// tuple of several.
    fn eval_payload(&mut self, f: &mut Frame, args: &[Expr]) -> Exec<Option<PValue>> {
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(self.eval(f, arg)?);
        }
        Ok(match values.len() {
            0 => None,
            1 => values.pop(),
            _ => Some(PValue::Tuple(values)),
        })
    }

    fn eval_call(&mut self, f: &mut Frame, name: &str, args: &[Expr]) -> Exec<Option<PValue>> {
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(self.eval(f, arg)?);
        }
        let index = Arc::clone(&self.index);
        let (fun, in_machine) = find_function(&index, &self.instances[f.id].machine, name)?;
        self.call(f.id, fun, in_machine, values)
    }

    fn eval(&mut self, f: &mut Frame, expr: &Expr) -> Exec<PValue> {
        Ok(match expr {
            Expr::IntLit(v, _) => PValue::Int(*v),
            Expr::FloatLit(v, _) => PValue::Float(OrderedFloat(*v)),
            Expr::BoolLit(v, _) => PValue::Bool(*v),
            Expr::StringLit(s, _) => PValue::String(s.clone()),
            Expr::NullLit(_) => PValue::Null,
            Expr::This(_) => PValue::MachineRef(f.id),
            Expr::HaltEvent(_) => PValue::EventId("halt".to_string()),
            Expr::Nondet(_) => PValue::Bool(self.choose_bool(false)?),
            Expr::FairNondet(_) => PValue::Bool(self.choose_bool(true)?),
            Expr::Iden(name, _) => self.read_var(f, name)?,
            Expr::Paren(inner, _) => self.eval(f, inner)?,
            Expr::UnnamedTuple(items, _) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    values.push(self.eval(f, item)?);
                }
                PValue::Tuple(values)
            }
            Expr::NamedTuple(items, _) => {
                let mut values = Vec::with_capacity(items.len());
                for (name, item) in items {
                    values.push((name.clone(), self.eval(f, item)?));
                }
                PValue::NamedTuple(values)
            }
            Expr::NamedTupleAccess(base, field, _) => {
                let value = self.eval(f, base)?;
                named_field(value, field)?
            }
            Expr::TupleAccess(base, idx, _) => {
                let value = self.eval(f, base)?;
                tuple_element(value, *idx)?
            }
            Expr::SeqMapAccess(base, index, _) => {
                let value = self.eval(f, base)?;
                let key = self.eval(f, index)?;
                index_value(value, &key)?
            }
            Expr::Keys(base, _) => match self.eval(f, base)? {
                PValue::Map(map) => PValue::Seq(map.into_keys().collect()),
                other => return bug(format!("keys of {other}, which is not a map")),
            },
            Expr::Values(base, _) => match self.eval(f, base)? {
                PValue::Map(map) => PValue::Seq(map.into_values().collect()),
                other => return bug(format!("values of {other}, which is not a map")),
            },
            Expr::Sizeof(base, _) => match self.eval(f, base)? {
                PValue::Seq(items) | PValue::Set(items) => PValue::Int(items.len() as i64),
                PValue::Map(map) => PValue::Int(map.len() as i64),
                PValue::String(s) => PValue::Int(s.chars().count() as i64),
                other => return bug(format!("sizeof {other}, which is not a collection")),
            },
            Expr::Default(ty, _) => self.default_value(ty),
            Expr::New(interface, args, _) => {
                let payload = self.eval_payload(f, args)?;
                PValue::MachineRef(self.new_machine(f.id, interface, payload)?)
            }
            Expr::FunCall(name, args, _) => self.eval_call(f, name, args)?.unwrap_or(PValue::Null),
            Expr::Neg(inner, _) => match self.eval(f, inner)? {
                // Integers wrap on overflow, like the C# runtime of upstream P.
                PValue::Int(i) => PValue::Int(i.wrapping_neg()),
                PValue::Float(x) => PValue::Float(OrderedFloat(-x.0)),
                other => return bug(format!("cannot negate {other}")),
            },
            Expr::Not(inner, _) => PValue::Bool(!self.eval_bool(f, inner, "'!'")?),
            Expr::BinOp(BinOp::And, lhs, rhs, _) => {
                PValue::Bool(self.eval_bool(f, lhs, "'&&'")? && self.eval_bool(f, rhs, "'&&'")?)
            }
            Expr::BinOp(BinOp::Or, lhs, rhs, _) => {
                PValue::Bool(self.eval_bool(f, lhs, "'||'")? || self.eval_bool(f, rhs, "'||'")?)
            }
            Expr::BinOp(op, lhs, rhs, _) => {
                let l = self.eval(f, lhs)?;
                let r = self.eval(f, rhs)?;
                binop(*op, l, r)?
            }
            Expr::Cast(inner, ty, _) => {
                let value = self.eval(f, inner)?;
                self.cast(value, ty)?
            }
            Expr::Choose(arg, _) => match arg {
                None => PValue::Bool(self.choose_bool(false)?),
                Some(arg) => match self.eval(f, arg)? {
                    PValue::Int(n) if n <= 0 => PValue::Int(0),
                    PValue::Int(n) if n > CHOOSE_LIMIT => {
                        return bug(format!("choose({n}) exceeds the maximum of {CHOOSE_LIMIT}"));
                    }
                    PValue::Int(n) => PValue::Int(self.choose_index(n as usize)? as i64),
                    PValue::Seq(items) | PValue::Set(items) => self.choose_element(items)?,
                    PValue::Map(map) => self.choose_element(map.into_keys().collect())?,
                    other => return bug(format!("cannot choose from {other}")),
                },
            },
            Expr::FormatString(fmt, args, _) => {
                let mut text = fmt.clone();
                for (i, arg) in args.iter().enumerate() {
                    let value = self.eval(f, arg)?;
                    text = text.replace(&format!("{{{i}}}"), &value.to_string());
                }
                PValue::String(text)
            }
        })
    }

    fn choose_element(&mut self, items: Vec<PValue>) -> Exec<PValue> {
        if items.is_empty() {
            return bug("cannot choose from an empty collection");
        }
        if items.len() as i64 > CHOOSE_LIMIT {
            return bug(format!(
                "choose from a collection of {} elements exceeds the maximum of {CHOOSE_LIMIT}",
                items.len()
            ));
        }
        let i = self.choose_index(items.len())?;
        Ok(items.into_iter().nth(i).unwrap_or(PValue::Null))
    }

    fn cast(&self, value: PValue, ty: &PType) -> Exec<PValue> {
        let target = self.resolve_type(ty);
        Ok(match (target, value) {
            (PType::Int, PValue::Int(i)) => PValue::Int(i),
            // Float to int truncates toward zero.
            (PType::Int, PValue::Float(x)) => PValue::Int(x.0 as i64),
            (PType::Int, PValue::EnumVal(_, elem)) => {
                PValue::Int(self.index.enum_values.get(&elem).copied().unwrap_or(0))
            }
            (PType::Float, PValue::Float(x)) => PValue::Float(x),
            (PType::Float, PValue::Int(i)) => PValue::Float(OrderedFloat(i as f64)),
            (PType::Named(name), value) if self.index.enums.contains_key(name) => match value {
                PValue::EnumVal(enum_name, _) if &enum_name != name => {
                    return bug(format!(
                        "invalid cast: value of type {enum_name} cannot be cast to {name}"
                    ));
                }
                PValue::EnumVal(..) => value,
                PValue::Int(i) => {
                    let elems = &self.index.enums[name];
                    match elems
                        .iter()
                        .find(|e| self.index.enum_values.get(*e) == Some(&i))
                    {
                        Some(elem) => PValue::EnumVal(name.clone(), elem.clone()),
                        None => {
                            return bug(format!("invalid cast: {i} is not a value of enum {name}"));
                        }
                    }
                }
                other => {
                    return bug(format!(
                        "invalid cast: cannot cast {other} to enum type {name}"
                    ));
                }
            },
            (PType::Int | PType::Float | PType::Bool | PType::StringType, PValue::Null)
            | (
                PType::Tuple(_)
                | PType::NamedTuple(_)
                | PType::Seq(_)
                | PType::Set(_)
                | PType::Map(..),
                PValue::Null,
            ) => {
                return bug(format!(
                    "invalid cast: cannot cast null to {}",
                    type_name(ty)
                ));
            }
            (PType::Int | PType::Float, other) => {
                return bug(format!(
                    "invalid cast: cannot cast {other} to {}",
                    type_name(ty)
                ));
            }
            // Other casts change only the static type.
            (_, value) => value,
        })
    }

    /// Follows typedefs to the underlying type.
    fn resolve_type<'t>(&'t self, ty: &'t PType) -> &'t PType {
        let mut ty = ty;
        for _ in 0..64 {
            match ty {
                PType::Named(name) => match self.index.typedefs.get(name) {
                    Some(inner) => ty = inner,
                    None => break,
                },
                _ => break,
            }
        }
        ty
    }

    fn default_value(&self, ty: &PType) -> PValue {
        match self.resolve_type(ty) {
            PType::Bool => PValue::Bool(false),
            PType::Int => PValue::Int(0),
            PType::Float => PValue::Float(OrderedFloat(0.0)),
            PType::StringType => PValue::String(String::new()),
            PType::Seq(_) => PValue::Seq(Vec::new()),
            PType::Set(_) => PValue::Set(Vec::new()),
            PType::Map(..) => PValue::Map(BTreeMap::new()),
            PType::Tuple(ts) => PValue::Tuple(ts.iter().map(|t| self.default_value(t)).collect()),
            PType::NamedTuple(fields) => PValue::NamedTuple(
                fields
                    .iter()
                    .map(|(n, t)| (n.clone(), self.default_value(t)))
                    .collect(),
            ),
            PType::Named(name) => match self.index.enums.get(name) {
                // The element with the lowest value, as in upstream P.
                Some(elems) => elems
                    .iter()
                    .min_by_key(|e| self.index.enum_values.get(*e).copied().unwrap_or(i64::MAX))
                    .map_or(PValue::Null, |e| PValue::EnumVal(name.clone(), e.clone())),
                None => PValue::Null,
            },
            PType::Event | PType::Machine | PType::Any | PType::Data => PValue::Null,
        }
    }

    /// Describes a failed assertion without a message: its condition and,
    /// when the source is known, its location.
    fn describe(&self, expr: &Expr, span: Span) -> String {
        let text = format_expr(expr);
        match self.files.get(span.file) {
            Some(file) => {
                let (line, column) = offset_to_line_col(&file.text, span.start);
                format!("{text} ({}:{line}:{column})", file.path.display())
            }
            None => text,
        }
    }
}

enum Entered {
    Done,
    Raised(Event),
    Goto(String, Option<PValue>),
}

enum WithHandler<'a> {
    Anon(&'a AnonEventHandler),
    Named(&'a str),
}

enum Handler<'a> {
    Do(&'a OnEventDoAction),
    Goto(&'a OnEventGotoState),
    Ignore,
}

fn state_in<'a>(index: &'a ProgramIndex, inst: &Instance) -> Option<&'a StateDecl> {
    index
        .machine(&inst.machine)?
        .body
        .states
        .iter()
        .find(|s| s.name == inst.state)
}

/// A function visible from `machine`: its own functions first, then global
/// ones. The flag tells whether it is a machine function (fields in scope).
fn find_function<'a>(
    index: &'a ProgramIndex,
    machine: &str,
    name: &str,
) -> Exec<(&'a FunDecl, bool)> {
    if let Some(fun) = index
        .machine(machine)
        .and_then(|m| m.body.funs.iter().find(|f| f.name == name))
    {
        return Ok((fun, true));
    }
    match index.global_funs.get(name) {
        Some(fun) => Ok((fun, false)),
        None => bug(format!("unknown function '{name}'")),
    }
}

fn find_handler<'a>(state: &'a StateDecl, event: &str) -> Option<Handler<'a>> {
    state.items.iter().find_map(|item| match item {
        StateBodyItem::OnEventDoAction(on) if on.events.iter().any(|e| e == event) => {
            Some(Handler::Do(on))
        }
        StateBodyItem::OnEventGotoState(on) if on.events.iter().any(|e| e == event) => {
            Some(Handler::Goto(on))
        }
        StateBodyItem::Ignore(events, _) if events.iter().any(|e| e == event) => {
            Some(Handler::Ignore)
        }
        _ => None,
    })
}

fn handles(state: &StateDecl, event: &str) -> bool {
    matches!(
        find_handler(state, event),
        Some(Handler::Do(_) | Handler::Goto(_))
    )
}

fn defers(state: &StateDecl, event: &str) -> bool {
    state.items.iter().any(
        |item| matches!(item, StateBodyItem::Defer(events, _) if events.iter().any(|e| e == event)),
    )
}

fn ignores(state: &StateDecl, event: &str) -> bool {
    state
        .items
        .iter()
        .any(|item| matches!(item, StateBodyItem::Ignore(events, _) if events.iter().any(|e| e == event)))
}

/// Whether a `receive` waiting for `events` takes `event`.
fn receives(events: &[String], event: &str) -> bool {
    event == "halt" || events.iter().any(|e| e == event)
}

fn seq_index(key: &PValue, len: usize, what: &str) -> Exec<usize> {
    match key {
        PValue::Int(i) if *i >= 0 && (*i as usize) < len => Ok(*i as usize),
        PValue::Int(i) => bug(format!(
            "index out of bounds: cannot {what} index {i} of a sequence of size {}",
            if what == "insert into" { len - 1 } else { len }
        )),
        other => bug(format!("sequence index {other} is not an integer")),
    }
}

fn named_field(value: PValue, field: &str) -> Exec<PValue> {
    match value {
        PValue::NamedTuple(fields) => match fields.into_iter().find(|(n, _)| n == field) {
            Some((_, v)) => Ok(v),
            None => bug(format!("named tuple has no field '{field}'")),
        },
        other => bug(format!("cannot read field '{field}' of {other}")),
    }
}

fn tuple_element(value: PValue, idx: usize) -> Exec<PValue> {
    match value {
        PValue::Tuple(items) if idx < items.len() => {
            Ok(items.into_iter().nth(idx).unwrap_or(PValue::Null))
        }
        other => bug(format!("cannot read element {idx} of {other}")),
    }
}

fn index_value(value: PValue, key: &PValue) -> Exec<PValue> {
    match value {
        PValue::Seq(items) | PValue::Set(items) => {
            let i = seq_index(key, items.len(), "read")?;
            Ok(items.into_iter().nth(i).unwrap_or(PValue::Null))
        }
        PValue::Map(mut map) => match map.remove(key) {
            Some(v) => Ok(v),
            None => bug(format!("key not found in map: {key}")),
        },
        other => bug(format!("cannot index into {other}")),
    }
}

fn binop(op: BinOp, l: PValue, r: PValue) -> Exec<PValue> {
    use PValue::{Bool, Float, Int};
    let overflow = || bug(format!("integer overflow in {l} {} {r}", op_symbol(op)));
    Ok(match (op, &l, &r) {
        // Integers wrap on overflow, like the C# runtime of upstream P.
        (BinOp::Add, Int(a), Int(b)) => Int(a.wrapping_add(*b)),
        (BinOp::Sub, Int(a), Int(b)) => Int(a.wrapping_sub(*b)),
        (BinOp::Mul, Int(a), Int(b)) => Int(a.wrapping_mul(*b)),
        (BinOp::Div | BinOp::Mod, Int(_), Int(0)) => {
            return bug(format!("division by zero in {l} {} {r}", op_symbol(op)));
        }
        (BinOp::Div, Int(a), Int(b)) => match a.checked_div(*b) {
            Some(v) => Int(v),
            None => return overflow(),
        },
        (BinOp::Mod, Int(a), Int(b)) => match a.checked_rem(*b) {
            Some(v) => Int(v),
            None => return overflow(),
        },
        (BinOp::Add, Float(a), Float(b)) => Float(OrderedFloat(a.0 + b.0)),
        (BinOp::Sub, Float(a), Float(b)) => Float(OrderedFloat(a.0 - b.0)),
        (BinOp::Mul, Float(a), Float(b)) => Float(OrderedFloat(a.0 * b.0)),
        (BinOp::Div, Float(a), Float(b)) => Float(OrderedFloat(a.0 / b.0)),
        (BinOp::Mod, Float(a), Float(b)) => Float(OrderedFloat(a.0 % b.0)),
        (BinOp::Add, PValue::String(a), PValue::String(b)) => PValue::String(format!("{a}{b}")),
        (BinOp::Eq, ..) => Bool(l == r),
        (BinOp::Ne, ..) => Bool(l != r),
        (BinOp::Lt, ..) => Bool(l < r),
        (BinOp::Gt, ..) => Bool(l > r),
        (BinOp::Le, ..) => Bool(l <= r),
        (BinOp::Ge, ..) => Bool(l >= r),
        (BinOp::In, _, PValue::Map(map)) => Bool(map.contains_key(&l)),
        (BinOp::In, _, PValue::Seq(items) | PValue::Set(items)) => Bool(items.contains(&l)),
        _ => {
            return bug(format!(
                "invalid operands for '{}': {l} and {r}",
                op_symbol(op)
            ));
        }
    })
}

fn op_symbol(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Mod => "%",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Gt => ">",
        BinOp::Le => "<=",
        BinOp::Ge => ">=",
        BinOp::And => "&&",
        BinOp::Or => "||",
        BinOp::In => "in",
    }
}

fn type_name(ty: &PType) -> String {
    match ty {
        PType::Bool => "bool".into(),
        PType::Int => "int".into(),
        PType::Float => "float".into(),
        PType::StringType => "string".into(),
        PType::Event => "event".into(),
        PType::Machine => "machine".into(),
        PType::Data => "data".into(),
        PType::Any => "any".into(),
        PType::Seq(_) => "seq".into(),
        PType::Set(_) => "set".into(),
        PType::Map(..) => "map".into(),
        PType::Tuple(_) | PType::NamedTuple(_) => "tuple".into(),
        PType::Named(name) => name.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_division_by_zero_and_min_over_minus_one_are_bugs() {
        assert!(binop(BinOp::Div, PValue::Int(1), PValue::Int(0)).is_err());
        assert!(binop(BinOp::Mod, PValue::Int(1), PValue::Int(0)).is_err());
        assert!(binop(BinOp::Div, PValue::Int(i64::MIN), PValue::Int(-1)).is_err());
        assert!(matches!(
            binop(BinOp::Add, PValue::Int(i64::MAX), PValue::Int(1)),
            Ok(PValue::Int(i64::MIN))
        ));
    }
}
