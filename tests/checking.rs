//! Which test cases a check runs, the strategies that search them, replay of
//! what they find, and the coverage `verify` reports.

use std::path::Path;

use party::checker::{CheckConfig, Strategy, check_with_config, replay};
use party::compiler::SourceFile;

fn compile(source: &str) -> party::compiler::CompiledProgram {
    let file = SourceFile {
        path: "test.p".into(),
        text: source.to_string(),
    };
    party::compiler::compile_sources(vec![file]).expect("the program compiles")
}

fn check_test(source: &str, test: &str) -> party::checker::CheckResult {
    let config = CheckConfig {
        test_case: Some(test.to_string()),
        iterations: 10,
        ..CheckConfig::default()
    };
    check_with_config(&compile(source), &config)
}

/// TestB's main machine fails as soon as it starts; TestA's never creates it.
const TWO_TESTS: &str = r#"
machine Main { start state Init { entry { } } }
machine BuggyDriver { start state Init { entry { assert false, "BuggyDriver ran"; } } }
test TestA [main = Main]: { Main, BuggyDriver };
test TestB [main = BuggyDriver]: { Main, BuggyDriver };
"#;

#[test]
fn a_test_runs_its_own_main_machine() {
    let a = check_test(TWO_TESTS, "TestA");
    assert!(a.ok, "{:?}", a.error);
    assert_eq!(a.tests, ["TestA"]);
    let b = check_test(TWO_TESTS, "TestB");
    assert_eq!(
        b.error.as_deref(),
        Some("Assertion failed: BuggyDriver ran")
    );
}

#[test]
fn an_unknown_test_name_lists_the_tests() {
    let error = check_test(TWO_TESTS, "TestC").error.expect("an error");
    assert!(
        error.contains("'TestC'") && error.contains("TestA, TestB"),
        "{error}"
    );
}

#[test]
fn parametric_test_names_match_upstream() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata/Feature1SMLevelDecls/Correct/ParamTest");
    let program = party::compiler::compile(&dir).expect("the program compiles");
    let names: Vec<String> = party::checker::test_cases(&program)
        .expect("the tests expand")
        .into_iter()
        .map(|case| case.name)
        .collect();
    let expected = std::fs::read_to_string(dir.join("ExpectedParametricTests.txt"))
        .expect("upstream lists the names it expects");
    let expected: Vec<&str> = expected
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    assert_eq!(names, expected);
}

/// Main expects worker 1 to reply first, which holds only when the
/// scheduler happens to run the workers in creation order.
const REPLY_RACE: &str = r#"
event Reply: int;
machine Worker {
    start state S {
        entry (payload: (client: machine, id: int)) { send payload.client, Reply, payload.id; }
    }
}
machine Main {
    start state Waiting {
        entry {
            new Worker((client = this, id = 1));
            new Worker((client = this, id = 2));
        }
        on Reply do (id: int) {
            assert id == 1, "worker 2 replied first";
            goto Done;
        }
    }
    state Done { ignore Reply; }
}
"#;

#[test]
fn pct_finds_an_ordering_bug_and_its_schedule_replays() {
    let program = compile(REPLY_RACE);
    let config = CheckConfig {
        strategy: Strategy::Pct,
        iterations: 100,
        ..CheckConfig::default()
    };
    let result = check_with_config(&program, &config);
    let error = result.error.expect("PCT finds the race");
    assert!(error.contains("worker 2 replied first"), "{error}");

    let schedule = result.schedule.expect("a failing run saves its schedule");
    let replayed = replay(&program, &schedule);
    assert!(!replayed.replay_diverged, "the replay follows the schedule");
    assert_eq!(replayed.error.as_deref(), Some(error.as_str()));
}

/// Main tosses coins, then fails, so the schedule of the failing run records
/// how every coin fell.
const COIN_TOSSES: &str = r#"
machine Main {
    start state Toss {
        entry {
            var tosses: int;
            var heads: int;
            while (tosses < 32) {
                if ($) { heads = heads + 1; }
                tosses = tosses + 1;
            }
            assert false, "tossed";
        }
    }
}
"#;

#[test]
fn the_same_seed_makes_the_same_choices() {
    let program = compile(COIN_TOSSES);
    for strategy in [Strategy::Random, Strategy::Pct] {
        let tosses = |seed| {
            let config = CheckConfig {
                strategy,
                seed,
                ..CheckConfig::default()
            };
            let schedule = check_with_config(&program, &config).schedule;
            schedule.expect("the first run fails").to_string()
        };
        assert_eq!(tosses(7), tosses(7), "{strategy:?}");
        assert_ne!(tosses(7), tosses(8), "{strategy:?}");
    }
}

/// `Failover` is only reachable through `Crash`, which nothing sends.
const UNREACHED_FAILOVER: &str = r#"
event Ping;
event Crash;
machine Main {
    start state Idle {
        entry { send this, Ping; }
        on Ping goto Busy;
        on Crash goto Failover;
    }
    state Busy { ignore Ping; }
    state Failover { }
}
"#;

#[test]
fn every_strategy_counts_the_runs_that_reached_each_state_and_handler() {
    let program = compile(UNREACHED_FAILOVER);
    for strategy in [
        Strategy::Hybrid,
        Strategy::Random,
        Strategy::Dfs,
        Strategy::Pct,
    ] {
        let config = CheckConfig {
            strategy,
            iterations: 10,
            ..CheckConfig::default()
        };
        let result = check_with_config(&program, &config);
        assert!(result.ok, "{strategy:?}: {:?}", result.error);
        let coverage = &result.coverage;
        assert_eq!(
            coverage.entered("Main", "Idle"),
            result.runs,
            "{strategy:?}"
        );
        assert_eq!(
            coverage.entered("Main", "Busy"),
            result.runs,
            "{strategy:?}"
        );
        assert_eq!(coverage.entered("Main", "Failover"), 0, "{strategy:?}");
        assert_eq!(
            coverage.handled("Main", "Idle", "Ping"),
            result.runs,
            "{strategy:?}"
        );
        assert_eq!(coverage.handled("Main", "Idle", "Crash"), 0, "{strategy:?}");
    }
}

#[test]
fn coverage_report_names_what_no_run_reached() {
    let program = compile(UNREACHED_FAILOVER);
    let config = CheckConfig {
        strategy: Strategy::Random,
        iterations: 10,
        ..CheckConfig::default()
    };
    let coverage = check_with_config(&program, &config).coverage;
    assert_eq!(
        coverage.summary(),
        "entered 2 of 3 states and ran 1 of 2 event handlers"
    );
    assert_eq!(
        coverage.unreached(),
        ["Main: on Crash in state Idle", "Main: state Failover"]
    );
    assert_eq!(
        coverage.report(),
        "Main\n  10  state Idle\n  10    on Ping\n   0    on Crash\n  10  state Busy\n   0  state Failover\n"
    );
}

/// Machine `B` belongs to another scenario than `TestA`.
const TWO_SCENARIOS: &str = r#"
event Done;
spec Finished observes Done {
    start state Waiting { on Done goto Seen; }
    state Seen { }
}
machine A { start state S { entry { announce Done; } } }
machine B { start state S { } }
test TestA [main = A]: assert Finished in { A };
test TestB [main = B]: { B };
"#;

#[test]
fn coverage_covers_the_machines_and_monitors_of_the_test_only() {
    let program = compile(TWO_SCENARIOS);
    let config = CheckConfig {
        test_case: Some("TestA".into()),
        iterations: 4,
        ..CheckConfig::default()
    };
    let coverage = check_with_config(&program, &config).coverage;
    assert_eq!(
        coverage.summary(),
        "entered 3 of 3 states and ran 1 of 1 event handlers"
    );
    assert!(
        coverage.unreached().is_empty(),
        "{:?}",
        coverage.unreached()
    );
}
