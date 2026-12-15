pub mod coverage;
pub mod program;
pub mod runtime;
pub mod scheduler;
pub mod testcase;
pub mod trace;
pub mod value;

use std::sync::Arc;

use rand::SeedableRng;
use rand::rngs::StdRng;

use crate::compiler::CompiledProgram;
use coverage::Coverage;
use program::ProgramIndex;
use runtime::{CutShort, RunOptions, Runtime};
use scheduler::{Chooser, DfsScheduler, PctScheduler};
use testcase::TestCase;
use trace::{Schedule, TraceEvent};

/// Stack size for checking: the interpreter recurses through nested
/// handlers, function calls and expressions.
const STACK_SIZE: usize = 256 * 1024 * 1024;

/// How runs pick their choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Strategy {
    /// Half the iterations systematic DFS (stopping early once every schedule
    /// was explored), the rest random.
    #[default]
    Hybrid,
    /// Random choices. Every other run lets each handler finish before another
    /// machine moves, and some runs bias every `$` to one answer.
    Random,
    /// Systematic depth-first exploration of every choice, including which
    /// machine runs at each `send` and `new`.
    Dfs,
    /// Probabilistic concurrency testing, as upstream P's `--sch-pct`:
    /// machines run in a random priority order that changes a few times per
    /// run. Finds bugs that need a few specific preemptions more reliably
    /// than random choices.
    Pct,
}

impl std::str::FromStr for Strategy {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "hybrid" => Ok(Strategy::Hybrid),
            "random" => Ok(Strategy::Random),
            "dfs" => Ok(Strategy::Dfs),
            "pct" => Ok(Strategy::Pct),
            other => Err(format!(
                "unknown strategy '{other}' (expected hybrid, random, dfs or pct)"
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CheckConfig {
    /// The test to check: a test case or test declaration name (checking all
    /// instances of a parametric test). All tests when `None`.
    pub test_case: Option<String>,
    /// Runs per test case.
    pub iterations: usize,
    /// Scheduling steps per run.
    pub max_steps: usize,
    pub strategy: Strategy,
    /// Priority changes per PCT run.
    pub priority_changes: usize,
    /// Seeds the random choices, so that a check with the same seed makes
    /// the same runs. Random by default.
    pub seed: u64,
}

impl Default for CheckConfig {
    fn default() -> Self {
        Self {
            test_case: None,
            iterations: 200,
            max_steps: runtime::DEFAULT_MAX_STEPS,
            strategy: Strategy::Hybrid,
            priority_changes: 3,
            seed: rand::random(),
        }
    }
}

/// Result of model checking, including trace on failure.
#[derive(Debug, Clone, Default)]
pub struct CheckResult {
    pub ok: bool,
    pub error: Option<String>,
    /// The test case the failure (or replay) is about.
    pub test: Option<String>,
    pub trace: Vec<TraceEvent>,
    pub schedule: Option<Schedule>,
    /// Test cases checked.
    pub tests: Vec<String>,
    /// Runs executed across all test cases.
    pub runs: usize,
    /// Runs that stopped at `max_steps` before the program finished.
    pub runs_at_step_limit: usize,
    /// Runs that stalled in a `receive` (`CutShort::Stalled`).
    pub stalled_runs: usize,
    /// The test cases whose every schedule DFS ran to its end.
    pub exhausted: Vec<Exhausted>,
    /// The states and event handlers those runs reached.
    pub coverage: Coverage,
    /// Set when a replay asked for choices its schedule does not have, which
    /// happens when the program changed since the schedule was recorded.
    pub replay_diverged: bool,
}

/// A test case whose every schedule DFS ran to its end, with none cut short.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exhausted {
    pub test: String,
    /// How many schedules the test case has: one run each.
    pub schedules: usize,
}

impl CheckResult {
    fn failure(message: impl Into<String>) -> Self {
        CheckResult {
            error: Some(message.into()),
            ..Default::default()
        }
    }
}

/// The test cases of a program, parametric tests expanded.
pub fn test_cases(program: &CompiledProgram) -> Result<Vec<TestCase>, String> {
    testcase::discover(&ProgramIndex::new(&program.programs))
}

/// The test cases `name` selects: the test case of that name, or all instances
/// of the test declaration of that name. All test cases without a name.
pub fn select_tests(cases: &[TestCase], name: Option<&str>) -> Result<Vec<TestCase>, String> {
    let Some(name) = name else {
        return Ok(cases.to_vec());
    };
    let exact: Vec<TestCase> = cases.iter().filter(|c| c.name == name).cloned().collect();
    if !exact.is_empty() {
        return Ok(exact);
    }
    let instances: Vec<TestCase> = cases
        .iter()
        .filter(|c| c.declaration == name)
        .cloned()
        .collect();
    if !instances.is_empty() {
        return Ok(instances);
    }
    let names: Vec<&str> = cases.iter().map(|c| c.name.as_str()).collect();
    Err(format!(
        "unknown test case '{name}'; available test cases: {}",
        names.join(", ")
    ))
}

/// Model check every test case of a program with the default configuration.
pub fn check(program: &CompiledProgram) -> Result<(), String> {
    let result = check_with_config(program, &CheckConfig::default());
    if result.ok {
        Ok(())
    } else {
        Err(result.error.unwrap_or_default())
    }
}

/// Model check the test cases `config` selects, stopping at the first bug.
pub fn check_with_config(program: &CompiledProgram, config: &CheckConfig) -> CheckResult {
    let _ = env_logger::try_init();
    with_big_stack(|| {
        let index = Arc::new(ProgramIndex::new(&program.programs));
        let cases = match testcase::discover(&index)
            .and_then(|cases| select_tests(&cases, config.test_case.as_deref()))
        {
            Ok(cases) => cases,
            Err(e) => return CheckResult::failure(e),
        };

        let mut result = CheckResult {
            ok: true,
            ..Default::default()
        };
        // Every random choice of the check derives from the seed.
        let mut rngs = StdRng::seed_from_u64(config.seed);
        for case in &cases {
            result.tests.push(case.name.clone());
            result.coverage.declare(&index, case);
            if let Err(failure) = check_case(&index, case, config, program, &mut rngs, &mut result)
            {
                return CheckResult {
                    tests: result.tests,
                    runs: result.runs,
                    runs_at_step_limit: result.runs_at_step_limit,
                    stalled_runs: result.stalled_runs,
                    exhausted: result.exhausted,
                    coverage: result.coverage,
                    ..*failure
                };
            }
        }
        result
    })
}

/// Runs `case` as `config` says, counting runs and coverage in `progress`.
/// Random and PCT runs take their random number generators from `rngs`.
fn check_case(
    index: &Arc<ProgramIndex>,
    case: &TestCase,
    config: &CheckConfig,
    program: &CompiledProgram,
    rngs: &mut StdRng,
    progress: &mut CheckResult,
) -> Result<(), Box<CheckResult>> {
    let n = config.iterations;
    let (dfs_runs, pct_runs, random_runs) = match config.strategy {
        Strategy::Hybrid => (n / 2, 0, n - n / 2),
        Strategy::Random => (0, 0, n),
        Strategy::Dfs => (n, 0, 0),
        Strategy::Pct => (0, n, 0),
    };
    let mut run = |chooser: Chooser, preemptive: bool| {
        let options = RunOptions {
            max_steps: config.max_steps,
            chooser,
            preemptive,
            files: Arc::clone(&program.files),
        };
        let mut rt = Runtime::with_test(Arc::clone(index), case.clone(), options);
        let outcome = rt.run();
        progress.runs += 1;
        progress.coverage.add_run(&rt.coverage);
        match rt.cut_short() {
            Some(CutShort::StepLimit) => progress.runs_at_step_limit += 1,
            Some(CutShort::Stalled) => progress.stalled_runs += 1,
            None => {}
        }
        match outcome {
            Ok(()) => Ok(rt),
            Err(e) => Err(failure(case, &rt, e.message)),
        }
    };

    let mut dfs = DfsScheduler::new(config.max_steps);
    for i in 0..dfs_runs {
        let rt = run(Chooser::Dfs(dfs), true)?;
        let cut_short = rt.cut_short().is_some();
        let Chooser::Dfs(next) = rt.into_chooser() else {
            unreachable!("a run keeps the chooser it was given");
        };
        dfs = next;
        if cut_short {
            dfs.mark_truncated();
        }
        if !dfs.prepare_for_next_iteration() {
            if dfs.is_complete() {
                progress.exhausted.push(Exhausted {
                    test: case.name.clone(),
                    schedules: i + 1,
                });
            }
            break;
        }
    }

    let mut pct = PctScheduler::new(config.priority_changes, StdRng::from_rng(rngs));
    for _ in 0..pct_runs {
        let Chooser::Pct(next) = run(Chooser::Pct(pct), true)?.into_chooser() else {
            unreachable!("a run keeps the chooser it was given");
        };
        pct = next;
        pct.prepare_for_next_iteration();
    }

    for i in 0..random_runs {
        // Alternate preemptive runs with runs whose handlers complete before
        // another machine moves, which reach deep protocol states sooner, and
        // rotate `$` through unbiased, always true and always false, so every
        // combination comes up once in six runs.
        let preemptive = i % 2 == 1;
        let bias = match (i / 2) % 3 {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        };
        run(Chooser::random(StdRng::from_rng(rngs), bias), preemptive)?;
    }
    Ok(())
}

fn failure(case: &TestCase, rt: &Runtime, message: String) -> Box<CheckResult> {
    Box::new(CheckResult {
        ok: false,
        error: Some(message),
        test: Some(case.name.clone()),
        trace: rt.tracer.events().to_vec(),
        schedule: Some(rt.get_schedule()),
        ..Default::default()
    })
}

/// Re-run the choices of a saved schedule.
pub fn replay(program: &CompiledProgram, schedule: &Schedule) -> CheckResult {
    let _ = env_logger::try_init();
    with_big_stack(|| {
        let index = Arc::new(ProgramIndex::new(&program.programs));
        let cases = match testcase::discover(&index) {
            Ok(cases) => cases,
            Err(e) => return CheckResult::failure(e),
        };
        let case = match &schedule.test {
            Some(name) => cases.iter().find(|c| &c.name == name),
            None if cases.len() == 1 => cases.first(),
            None => None,
        };
        let Some(case) = case.cloned() else {
            return CheckResult::failure(format!(
                "the schedule is for test case '{}', which the program does not declare",
                schedule.test.as_deref().unwrap_or("?")
            ));
        };

        let options = RunOptions {
            files: Arc::clone(&program.files),
            ..RunOptions::default()
        };
        let mut rt = Runtime::with_test(index, case.clone(), options);
        rt.set_schedule(schedule.clone());
        let outcome = rt.run();
        CheckResult {
            ok: outcome.is_ok(),
            error: outcome.err().map(|e| e.message),
            test: Some(case.name.clone()),
            trace: rt.tracer.events().to_vec(),
            schedule: Some(rt.get_schedule()),
            tests: vec![case.name],
            runs: 1,
            replay_diverged: rt.replay_diverged(),
            ..Default::default()
        }
    })
}

/// Runs `f` on a thread with a large stack.
fn with_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(STACK_SIZE)
            .spawn_scoped(scope, f)
            // Spawning only fails when the OS refuses a thread; nothing to recover.
            .expect("failed to start the checker thread")
            .join()
            // Propagate a panic of the checker thread as our own.
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}
