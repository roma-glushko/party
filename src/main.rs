use std::path::{Path, PathBuf};
use std::time::Instant;

use clap::{Parser, Subcommand};
use party::checker::coverage::Coverage;
use party::checker::trace::Schedule;
use party::checker::{CheckConfig, CheckResult, Strategy};
use party::compiler::CompiledProgram;

#[derive(Parser)]
#[command(
    name = "party",
    version,
    about = "Party — P lAnguage in RusT, formal verification for distributed systems",
    long_about = "Party is a Rust implementation of the P language compiler and model checker.\n\
                  P is a state-machine based language for modeling and verifying\n\
                  complex distributed systems.\n\n\
                  Commands:\n  \
                    lint    — Check .p files for syntax and type errors\n  \
                    format  — Auto-format .p source files\n  \
                    verify  — Run model checking to find concurrency bugs\n\n\
                  Examples:\n  \
                    party lint myproject/\n  \
                    party format src/ --check\n  \
                    party verify myproject/ -t TestName\n  \
                    party verify myproject/ --replay bug.prun",
    after_help = "See https://p-org.github.io/P/ for P language documentation."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check .p files for parse errors and type errors.
    ///
    /// Runs the parser and type checker on the program's .p files. Reports
    /// errors with file, line, and column info.
    /// Exit code 0 if no errors, 1 if errors found.
    Lint {
        #[arg(help = PATH_HELP, long_help = PATH_LONG_HELP)]
        path: PathBuf,
    },

    /// Auto-format .p source files with consistent style.
    ///
    /// By default, formats files in place. Use --check to verify
    /// formatting without modifying files (useful in CI), or --diff
    /// to see the changes formatting would make.
    ///
    /// Style: 2-space indent and consistent spacing. Blank lines, and
    /// line breaks inside a declaration or statement, stay where you
    /// put them; a run of blank lines shrinks to one. Machines, states
    /// and functions get a blank line around them. Empty bodies go on
    /// one line.
    Format {
        #[arg(help = PATH_HELP, long_help = PATH_LONG_HELP)]
        path: PathBuf,

        /// Check formatting without modifying files.
        /// Exit code 0 if all formatted, 1 if changes needed.
        #[arg(long = "check")]
        check: bool,

        /// Print the changes formatting would make, as a unified diff,
        /// without modifying files.
        /// Exit code 0 if all formatted, 1 if changes needed.
        #[arg(long = "diff")]
        diff: bool,
    },

    /// Run formal verification (model checking) on a P program.
    ///
    /// Explores interleavings of the program's machines and nondeterministic
    /// choices to find assertion violations, unhandled events, deadlocks and
    /// liveness bugs. The default strategy runs half the iterations as a
    /// systematic DFS and the rest randomly.
    ///
    /// On finding a bug, prints a counterexample trace and saves the
    /// schedule to <test>.prun in the project directory for deterministic
    /// replay. Otherwise reports how many runs stopped before the program
    /// finished, how many states and event handlers the runs reached, and
    /// names those no run reached.
    ///
    /// Examples:
    ///   party verify myproject/
    ///   party verify myproject/ -t TestSafety
    ///   party verify myproject/ --replay myproject/TestSafety.prun
    Verify {
        #[arg(help = PATH_HELP, long_help = PATH_LONG_HELP)]
        path: PathBuf,

        /// Name of the test case to verify, or of a parametric test
        /// declaration to verify all its instances.
        /// Required when the program declares several tests.
        #[arg(short = 't', long = "testcase", alias = "tc")]
        testcase: Option<String>,

        /// Number of runs per test case
        #[arg(short = 'i', long = "iterations", default_value_t = CheckConfig::default().iterations)]
        iterations: usize,

        /// Maximum scheduling steps per run
        #[arg(short = 's', long = "max-steps", default_value_t = CheckConfig::default().max_steps)]
        max_steps: usize,

        /// Exploration strategy: 'hybrid' (DFS, then random), 'random', 'dfs'
        /// or 'pct' (probabilistic concurrency testing)
        #[arg(long = "strategy", default_value = "hybrid")]
        strategy: Strategy,

        /// Priority changes per run of the 'pct' strategy
        #[arg(long = "priority-changes", default_value_t = CheckConfig::default().priority_changes)]
        priority_changes: usize,

        /// Seed for the random choices: a check with the same seed and
        /// options makes the same runs. Without it, Party picks a seed and
        /// prints it.
        #[arg(long = "seed")]
        seed: Option<u64>,

        /// After a clean check, list how many runs reached each state and
        /// event handler, not only those no run reached
        #[arg(long = "coverage")]
        coverage: bool,

        /// Replay a saved schedule file (.prun) to reproduce a bug
        /// deterministically. Schedule files are saved when a bug is found.
        #[arg(long = "replay")]
        replay: Option<PathBuf>,
    },
}

/// The program a command reads, found as `project::source_files` finds it.
const PATH_HELP: &str = "A .p file, a P project, or a directory of .p files";
const PATH_LONG_HELP: &str = "A .p file, a P project, or a directory of .p files.\n\n\
    A P project is a .pproj file, or a directory that holds one. Its .p files are those \
    the .pproj lists, and they can be in other directories. In a directory without a \
    .pproj, the .p files are those in it and in the directories directly inside it, such \
    as PSrc/, PSpec/ and PTst/.";

const SEPARATOR: &str = "----------------------------------------";

/// Rust ignores SIGPIPE, so printing to a pipe whose reader is gone, as in
/// `party lint . | head`, fails, and `println!` panics on the failure. With the
/// default action, the system stops Party quietly, as it stops other tools.
#[cfg(unix)]
fn restore_default_sigpipe() {
    // SAFETY: no other thread exists yet, and SIG_DFL is SIGPIPE's own default.
    // `signal` fails only for an invalid signal, so its result needs no check.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn restore_default_sigpipe() {}

fn main() {
    restore_default_sigpipe();
    let _ = env_logger::try_init();
    let cli = Cli::parse();
    // Print only from this thread, and never while another thread runs: macOS
    // sends SIGPIPE to the process rather than to the thread that wrote, so
    // another thread could take the signal while the failed print panics.
    std::process::exit(run(cli));
}

fn run(cli: Cli) -> i32 {
    match cli.command {
        Command::Format { path, check, diff } => run_format(&path, check, diff),
        Command::Lint { path } => match run_compile(&path) {
            Some(_) => 0,
            None => 1,
        },
        Command::Verify {
            path,
            testcase,
            iterations,
            max_steps,
            strategy,
            priority_changes,
            seed,
            coverage,
            replay,
        } => {
            let Some(program) = run_compile(&path) else {
                return 1;
            };
            let config = CheckConfig {
                test_case: testcase,
                iterations,
                max_steps,
                strategy,
                priority_changes,
                seed: seed.unwrap_or_else(rand::random),
            };
            match replay {
                Some(schedule) => run_replay(&program, &config, &schedule),
                None => run_verify(&path, &program, config, coverage),
            }
        }
    }
}

/// Checks the selected tests. `full_coverage` lists every state and handler
/// with the runs that reached it, instead of only the unreached ones.
fn run_verify(
    path: &Path,
    program: &CompiledProgram,
    mut config: CheckConfig,
    full_coverage: bool,
) -> i32 {
    let cases = match party::checker::test_cases(program) {
        Ok(cases) => cases,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    if config.test_case.is_none() {
        let mut declarations: Vec<&str> = cases.iter().map(|c| c.declaration.as_str()).collect();
        declarations.dedup();
        if let [only] = declarations.as_slice() {
            config.test_case = Some(only.to_string());
        } else {
            eprintln!(
                "error: the program declares {} tests; choose one with --testcase (-t). Possible options are:",
                declarations.len()
            );
            for case in &cases {
                eprintln!("  {}", case.name);
            }
            return 1;
        }
    }
    let selected = match party::checker::select_tests(&cases, config.test_case.as_deref()) {
        Ok(selected) => selected,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };

    println!("{SEPARATOR}");
    for case in &selected {
        println!(".. Checking test case: {}", case.name);
    }
    println!(
        "Starting model checking ...\n  Strategy: {:?}, iterations per test case: {}, max steps: {}, seed: {}",
        config.strategy, config.iterations, config.max_steps, config.seed
    );
    let start = Instant::now();
    let result = party::checker::check_with_config(program, &config);
    println!(
        "... Model checking completed in {:.2}s ({} runs)",
        start.elapsed().as_secs_f64(),
        result.runs
    );
    if result.ok {
        println!("... Found 0 bugs.");
        report_exhausted(&result);
        report_cut_short(&result, config.max_steps);
        report_coverage(&result.coverage, full_coverage);
        println!("{SEPARATOR}");
        return 0;
    }

    report_bug(&result);
    if let Some(schedule) = &result.schedule {
        let file = schedule_path(path, result.test.as_deref());
        match schedule.save(&file) {
            Ok(()) => {
                eprintln!("Schedule saved to: {}", file.display());
                eprintln!(
                    "Replay with: party verify {} --replay {}",
                    path.display(),
                    file.display()
                );
            }
            Err(e) => eprintln!("warning: could not save schedule: {e}"),
        }
    }
    println!("{SEPARATOR}");
    1
}

/// Names the test cases whose every schedule DFS ran to its end. Party's
/// schedules are not all of P's, so the report says which ones it covers.
fn report_exhausted(result: &CheckResult) {
    for exhausted in &result.exhausted {
        match exhausted.schedules {
            1 => println!("... DFS explored the one schedule of {}.", exhausted.test),
            n => println!("... DFS explored all {n} schedules of {}.", exhausted.test),
        }
    }
    if !result.exhausted.is_empty() {
        println!(
            "... In these schedules, a handler paused at a send, new or receive goes on only after \
             the handlers that ran meanwhile have finished. Upstream P also runs schedules that \
             switch between unfinished handlers."
        );
    }
}

/// Counts the runs that stopped before the program finished, which a clean
/// check covers only up to where they stopped.
fn report_cut_short(result: &CheckResult, max_steps: usize) {
    let runs = result.runs;
    if result.runs_at_step_limit > 0 {
        println!(
            "... {} of {runs} runs stopped at the limit of {max_steps} steps (-s) before the program finished.",
            result.runs_at_step_limit
        );
    }
    if result.stalled_runs > 0 {
        println!(
            "... {} of {runs} runs stopped in a receive that Party cannot continue (a limit of Party, \
             not a deadlock). Waiting for the event in a state that handles it, instead of in a \
             'receive', avoids this.",
            result.stalled_runs
        );
    }
}

fn report_coverage(coverage: &Coverage, full: bool) {
    println!("... Coverage: {}.", coverage.summary());
    if full {
        println!("... Runs that reached each state and event handler:");
        for line in coverage.report().lines() {
            println!("  {line}");
        }
        return;
    }
    let unreached = coverage.unreached();
    if !unreached.is_empty() {
        println!("... No run reached:");
        for site in unreached {
            println!("  {site}");
        }
    }
}

fn run_replay(program: &CompiledProgram, config: &CheckConfig, file: &Path) -> i32 {
    let schedule = match Schedule::load(file) {
        Ok(schedule) => schedule,
        Err(e) => {
            eprintln!("error: cannot load schedule: {e}");
            return 1;
        }
    };
    if let (Some(wanted), Some(recorded)) = (&config.test_case, &schedule.test)
        && wanted != recorded
    {
        eprintln!(
            "error: {} was recorded for test case '{recorded}', not '{wanted}'",
            file.display()
        );
        return 1;
    }
    println!("{SEPARATOR}");
    println!("Replaying schedule from {} ...", file.display());
    let result = party::checker::replay(program, &schedule);
    if result.replay_diverged {
        eprintln!(
            "warning: the run did not follow the schedule (the program probably changed since it was recorded); \
             the result may not reproduce the original bug"
        );
    }
    if result.ok {
        println!("... Found 0 bugs.");
        println!("{SEPARATOR}");
        return 0;
    }
    report_bug(&result);
    println!("{SEPARATOR}");
    1
}

fn report_bug(result: &CheckResult) {
    eprintln!("... Found a bug.");
    if let Some(test) = &result.test {
        eprintln!("Test case: {test}");
    }
    if let Some(message) = &result.error {
        eprintln!("Error: {message}");
    }
    if result.trace.is_empty() {
        return;
    }
    const SHOWN: usize = 30;
    let skipped = result.trace.len().saturating_sub(SHOWN);
    eprintln!();
    eprintln!(
        "=== Counterexample Trace (last {} of {} steps) ===",
        result.trace.len() - skipped,
        result.trace.len()
    );
    if skipped > 0 {
        eprintln!("  ... ({skipped} earlier steps omitted)");
    }
    for event in &result.trace[skipped..] {
        eprintln!("  {event}");
    }
    eprintln!("=== End Trace ===");
}

/// `<project dir>/<test>.prun`: the project directory is the given directory,
/// or the one holding the given .pproj or .p file.
fn schedule_path(project: &Path, test: Option<&str>) -> PathBuf {
    let dir = if project.is_dir() {
        project
    } else {
        project.parent().unwrap_or(Path::new("."))
    };
    let name: String = test
        .unwrap_or("party")
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!("{name}.prun"))
}

fn run_compile(path: &Path) -> Option<CompiledProgram> {
    use party::compiler::project;

    if path.is_dir() {
        println!(".. Searching for a P project file *.pproj locally in the current folder");
    }
    let project_file = project::project_file(path);
    if let Some(project_file) = &project_file {
        println!(".. Found P project file: {}", project_file.display());
    }
    println!("{SEPARATOR}");
    match &project_file {
        Some(project_file) => println!("==== Loading project file: {}", project_file.display()),
        None => println!("==== Loading project: {}", path.display()),
    }
    let files = match project::source_files(path) {
        Ok(files) => files,
        Err(e) => {
            eprintln!("error: {e}");
            println!("{SEPARATOR}");
            return None;
        }
    };
    for file in &files {
        println!("....... includes p file: {}", file.display());
    }
    println!("{SEPARATOR}");

    println!("Parsing ...");
    println!("Type checking ...");
    let start = Instant::now();
    match party::compiler::compile_files(&files) {
        Ok(program) => {
            println!(
                "No errors found.  [done in {:.2}s]",
                start.elapsed().as_secs_f64()
            );
            println!("{SEPARATOR}");
            Some(program)
        }
        Err(errors) => {
            for e in &errors {
                eprintln!("error: {e}");
            }
            println!("{SEPARATOR}");
            None
        }
    }
}

/// Formats the files of the program at `path` in place. With `check`, lists
/// those that need formatting instead, and with `diff`, prints the changes
/// formatting would make; either leaves the files as they are and fails when
/// one needs formatting.
fn run_format(path: &Path, check: bool, diff: bool) -> i32 {
    use party::compiler::project;

    // A project's files can lie outside `path`: name the list they come from.
    if let Some(project_file) = project::project_file(path) {
        eprintln!(".. Found P project file: {}", project_file.display());
    }
    let files = match project::source_files(path) {
        Ok(files) => files,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };

    let write = !check && !diff;
    let mut unformatted = Vec::new();
    for file in &files {
        let Some((source, formatted)) = format_file(file) else {
            return 1;
        };
        if formatted == source {
            continue;
        }
        if diff {
            let name = file.display().to_string();
            let changes = similar::TextDiff::from_lines(&source, &formatted);
            print!("{}", changes.unified_diff().header(&name, &name));
        }
        if write {
            if let Err(e) = std::fs::write(file, &formatted) {
                eprintln!("Error writing {}: {e}", file.display());
                return 1;
            }
            println!("Formatted {}", file.display());
        }
        unformatted.push(file);
    }

    if write {
        match unformatted.len() {
            0 => println!("All {} files already formatted.", files.len()),
            n => println!("Formatted {n} of {} files.", files.len()),
        }
        return 0;
    }
    if check {
        if unformatted.is_empty() {
            println!("All {} files are formatted.", files.len());
        } else {
            eprintln!("The following files need formatting:");
            for f in &unformatted {
                eprintln!("  {}", f.display());
            }
        }
    }
    i32::from(!unformatted.is_empty())
}

/// The text of `file` and its formatted text, or `None` once the reason it
/// cannot be formatted is reported.
fn format_file(file: &Path) -> Option<(String, String)> {
    use party::compiler::errors::offset_to_line_col;

    let source = match std::fs::read_to_string(file) {
        Ok(source) => source,
        Err(e) => {
            eprintln!("Error reading {}: {e}", file.display());
            return None;
        }
    };
    let tokens = match party::compiler::lexer::lex(&source) {
        Ok(t) => t,
        Err(e) => {
            let (line, col) = offset_to_line_col(&source, e.offset);
            eprintln!(
                "{}:{line}:{col}: lexer error: unexpected token '{}'",
                file.display(),
                e.text
            );
            return None;
        }
    };
    let mut parser = party::compiler::parser::Parser::new(tokens, source.clone());
    let program = match parser.parse_program() {
        Ok(p) => p,
        Err(e) => {
            let (line, col) = offset_to_line_col(&source, e.span.start);
            eprintln!("{}:{line}:{col}: parse error: {e}", file.display());
            return None;
        }
    };
    match party::compiler::formatter::format_program_with_source(&program, &source) {
        Ok(formatted) => Some((source, formatted)),
        Err(span) => {
            let (line, col) = offset_to_line_col(&source, span.start);
            eprintln!(
                "{}:{line}:{col}: cannot format PVerifier syntax (proofs, invariants, `pure` functions, contracts)",
                file.display()
            );
            None
        }
    }
}
