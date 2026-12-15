//! What `verify` reports for small programs whose verdict upstream P
//! settles: the bugs it must find and the programs it must pass.

use party::checker::{CheckConfig, CheckResult, check_with_config, replay};
use party::compiler::SourceFile;

fn compile(source: &str) -> party::compiler::CompiledProgram {
    let file = SourceFile {
        path: "test.p".into(),
        text: source.to_string(),
    };
    party::compiler::compile_sources(vec![file]).expect("the program compiles")
}

fn check(source: &str) -> CheckResult {
    let config = CheckConfig {
        iterations: 50,
        ..CheckConfig::default()
    };
    check_with_config(&compile(source), &config)
}

fn assert_passes(source: &str) {
    let result = check(source);
    assert!(result.ok, "unexpected bug: {:?}", result.error);
}

fn assert_finds(source: &str, bug: &str) {
    let error = check(source).error.expect("a bug is found");
    assert!(error.contains(bug), "expected '{bug}', got: {error}");
}

#[test]
fn deferred_events_wait_while_later_ones_are_handled() {
    assert_passes(
        r#"
        event D; event E1; event E2;
        machine Main {
            start state Init {
                entry { var r: machine; r = new Receiver(); send r, D; send r, E1; send r, E2; }
            }
        }
        machine Receiver {
            var count: int;
            start state S {
                defer D;
                on E1 do { count = count + 1; }
                on E2 do {
                    count = count + 1;
                    assert count == 2, "E1 was dropped";
                    goto Done;
                }
            }
            state Done { on D do { } }
        }
        "#,
    );
}

#[test]
fn a_monitor_sees_each_event_once() {
    assert_passes(
        r#"
        event Ping;
        spec CountPings observes Ping {
            var n: int;
            start state Watch {
                on Ping do { n = n + 1; assert n <= 1, "seen twice"; }
            }
        }
        machine Main {
            start state Init { entry { new Sender(new Receiver()); } }
        }
        machine Sender { start state S { entry (r: machine) { send r, Ping; } } }
        machine Receiver { start state S { on Ping do { } } }
        "#,
    );
}

#[test]
fn an_event_raised_by_a_named_handler_is_handled() {
    assert_finds(
        r#"
        event E; event F;
        machine Main { start state Init { entry { send new Worker(), E; } } }
        machine Worker {
            start state S {
                on E do HandleE;
                on F do { assert false, "F was handled"; }
            }
            fun HandleE() { raise F; }
        }
        "#,
        "F was handled",
    );
}

#[test]
fn a_goto_in_a_named_entry_function_changes_state() {
    assert_finds(
        r#"
        machine Main {
            start state Init { entry InitFn; }
            state Next { entry { assert false, "reached Next"; } }
            fun InitFn() { goto Next; }
        }
        "#,
        "reached Next",
    );
}

#[test]
fn a_receive_nothing_can_satisfy_is_a_deadlock() {
    assert_finds(
        r#"
        event Val: int;
        machine Main {
            start state Init {
                entry {
                    receive { case Val: (x: int) { } }
                    assert false, "ran past the receive";
                }
            }
        }
        "#,
        "deadlock: Main#0 waits to receive Val",
    );
}

#[test]
fn halt_ends_a_machine_waiting_in_a_receive() {
    // Worker has no handler for F: it may only stay quiet because the
    // halt it received while waiting for E halted it.
    assert_passes(
        r#"
        event E; event F;
        machine Worker { start state S { entry { receive { case E: { } } } } }
        machine Main {
            start state Init {
                entry { var w: machine; w = new Worker(); send w, halt; send w, F; }
            }
        }
        "#,
    );
}

#[test]
fn a_bug_that_depends_on_choose_is_found_and_replays() {
    let program = compile(
        r#"
        machine Main {
            start state Init {
                entry { var x: int; x = choose(10); assert x != 7, format("picked {0}", x); }
            }
        }
        "#,
    );
    let result = check_with_config(&program, &CheckConfig::default());
    assert_eq!(result.error.as_deref(), Some("Assertion failed: picked 7"));
    let replayed = replay(&program, &result.schedule.expect("a schedule"));
    assert_eq!(
        replayed.error.as_deref(),
        Some("Assertion failed: picked 7")
    );
}

#[test]
fn integer_division_by_zero_is_a_bug() {
    assert_finds(
        "machine Main { var zero: int; start state S { entry { var x: int; x = 10 / zero; } } }",
        "division by zero",
    );
}

#[test]
fn integers_wrap_around_like_upstream() {
    assert_passes(
        r#"
        machine Main {
            start state S {
                entry {
                    var x: int;
                    var i: int;
                    // Literals are 32-bit, so build 2^62 by doubling.
                    x = 1;
                    while (i < 62) { x = x * 2; i = i + 1; }
                    assert x > 0, "int is narrower than 64 bits";
                    x = x * 2;
                    assert x < 0, "did not wrap";
                }
            }
        }
        "#,
    );
}

#[test]
fn casting_a_float_to_float_keeps_its_value() {
    assert_passes(
        r#"
        machine Main {
            start state S {
                entry { var f: float; f = 3.5; assert (f as float) == 3.5, "value changed"; }
            }
        }
        "#,
    );
}

#[test]
fn a_long_loop_runs_to_its_end() {
    // Longer than the 100,000 iterations after which loops used to stop.
    // The program makes no choices, so one run checks it.
    let program = compile(
        r#"
        machine Main {
            start state S {
                entry { var i: int; while (i < 200000) { i = i + 1; } assert i == 200000, "stopped early"; }
            }
        }
        "#,
    );
    let config = CheckConfig {
        iterations: 1,
        ..CheckConfig::default()
    };
    let result = check_with_config(&program, &config);
    assert!(result.ok, "{:?}", result.error);
}

#[test]
fn removing_a_missing_key_leaves_a_map_unchanged() {
    assert_passes(
        r#"
        machine Main {
            start state S {
                entry { var m: map[int, int]; m[1] = 10; m -= (3); assert sizeof(m) == 1, "map changed"; }
            }
        }
        "#,
    );
}

#[test]
fn a_machine_type_can_be_a_tuple_field_type() {
    assert_passes(
        r#"
        type tReq = (source: Client, amount: int);
        machine Client {
            start state S {
                entry { var r: tReq; r = (source = this, amount = 5); assert r.amount == 5; }
            }
        }
        machine Main { start state S { entry { new Client(); } } }
        "#,
    );
}

#[test]
fn implementations_are_checked_like_tests() {
    assert_finds(
        r#"
        machine Driver { start state S { entry { assert false, "Driver ran"; } } }
        implementation Impl [main = Driver]: { Driver };
        "#,
        "Driver ran",
    );
}
