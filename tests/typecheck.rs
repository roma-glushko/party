//! What the static checks accept and reject, and where they report errors.

use party::compiler::SourceFile;

/// The compile errors of a program made of the given files, as displayed.
fn errors_in(files: &[(&str, &str)]) -> Vec<String> {
    let sources = files
        .iter()
        .map(|(name, text)| SourceFile {
            path: name.into(),
            text: text.to_string(),
        })
        .collect();
    match party::compiler::compile_sources(sources) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(|e| e.to_string()).collect(),
    }
}

fn assert_compiles(source: &str) {
    let errors = errors_in(&[("test.p", source)]);
    assert!(errors.is_empty(), "expected no errors, got {errors:#?}");
}

/// Asserts the program has exactly one error, and that it mentions each of
/// `parts`.
fn assert_one_error(source: &str, parts: &[&str]) {
    let errors = errors_in(&[("test.p", source)]);
    assert_eq!(errors.len(), 1, "expected one error, got {errors:#?}");
    for part in parts {
        assert!(
            errors[0].contains(part),
            "{:?} should mention {part:?}",
            errors[0]
        );
    }
}

// ---- Exit and `with` handlers run mid-transition: no raise, no goto ----

#[test]
fn exit_handler_cannot_call_a_function_that_raises() {
    assert_one_error(
        r#"
        event E;
        machine Main {
            start state A {
                entry { goto B; }
                exit { Helper(); }
            }
            state B { }
            fun Helper() { Deeper(); }
            fun Deeper() { raise E; }
        }
        "#,
        &["test.p:6:", "exit handler", "'Helper'", "raise"],
    );
}

#[test]
fn named_exit_function_cannot_change_state() {
    assert_one_error(
        r#"
        machine Main {
            start state A {
                entry { goto B; }
                exit Leave;
            }
            state B { }
            fun Leave() { goto B; }
        }
        "#,
        &["'Leave'", "exit handler", "change state"],
    );
}

#[test]
fn transition_handler_cannot_raise() {
    assert_one_error(
        r#"
        event E;
        event F;
        machine Main {
            start state A {
                entry { raise E; }
                on E goto B with { raise F; }
            }
            state B { ignore F; }
        }
        "#,
        &["transition handler", "raise"],
    );
}

#[test]
fn named_transition_function_cannot_raise_through_a_call() {
    assert_one_error(
        r#"
        event E;
        event F;
        machine Main {
            start state A {
                entry { raise E; }
                on E goto B with Move;
            }
            state B { ignore F; }
            fun Move() { Notify(); }
            fun Notify() { raise F; }
        }
        "#,
        &["'Move'", "transition handler", "raise"],
    );
}

#[test]
fn raise_in_exit_handler_is_reported_once() {
    assert_one_error(
        r#"
        event E;
        machine Main {
            start state A {
                entry { goto B; }
                exit { raise E; }
            }
            state B { }
        }
        "#,
        &["exit handler", "raise"],
    );
}

#[test]
fn exit_handler_may_send_and_receive_through_calls() {
    assert_compiles(
        r#"
        event Ping;
        machine Main {
            start state A {
                entry { goto B; }
                exit { Wait(); }
            }
            state B { }
            fun Wait() {
                send this, Ping;
                receive { case Ping: { } }
            }
        }
        "#,
    );
}

// ---- Spec monitors only observe ----

#[test]
fn spec_cannot_call_a_function_that_announces() {
    assert_one_error(
        r#"
        event Tick;
        event Tock;
        fun Echo() { announce Tock; }
        spec Clock observes Tick {
            start state S {
                on Tick do { Echo(); }
            }
        }
        machine Main { start state S { } }
        "#,
        &["test.p:7:", "'Clock'", "'Echo'", "send"],
    );
}

#[test]
fn spec_cannot_call_a_recursive_function_that_chooses() {
    assert_one_error(
        r#"
        event Tick: int;
        fun Pick(n: int): int {
            if (n <= 0) { return choose(10); }
            return Pick(n - 1);
        }
        spec Picker observes Tick {
            var last: int;
            start state S {
                on Tick do (n: int) { last = Pick(n); }
            }
        }
        machine Main { start state S { } }
        "#,
        &["'Picker'", "'Pick'", "nondeterministic"],
    );
}

#[test]
fn spec_may_call_a_recursive_pure_function() {
    assert_compiles(
        r#"
        event Tick: int;
        fun Countdown(n: int) {
            if (n > 0) { Countdown(n - 1); }
        }
        spec Counter observes Tick {
            start state S {
                on Tick do (n: int) { Countdown(n); }
            }
        }
        machine Main { start state S { } }
        "#,
    );
}

#[test]
fn spec_cannot_choose() {
    assert_one_error(
        r#"
        event Tick;
        spec Coin observes Tick {
            var heads: bool;
            start state S {
                on Tick do { heads = $; }
            }
        }
        machine Main { start state S { } }
        "#,
        &["spec machine", "nondeterministic"],
    );
}

#[test]
fn send_in_spec_is_reported_once() {
    assert_one_error(
        r#"
        event Tick;
        spec Loud observes Tick {
            start state S {
                on Tick do { send default(machine), Tick; }
            }
        }
        machine Main { start state S { } }
        "#,
        &["spec machine", "send"],
    );
}

// ---- Parametric tests ----

const PARAMS: &str = r#"
    param n: int;
    param fast: bool;
    machine Main { start state S { } }
"#;

fn assert_test_decl_error(test_decl: &str, parts: &[&str]) {
    assert_one_error(&format!("{PARAMS}\n{test_decl}"), parts);
}

#[test]
fn parametric_test_compiles() {
    assert_compiles(&format!(
        "{PARAMS}\ntest param (n in [1, 2], fast in [true, false]) assume (n > 1 || fast) (2 wise) T [main=Main]: {{Main}};"
    ));
}

#[test]
fn test_parameter_must_be_declared() {
    assert_test_decl_error(
        "test param (size in [1, 2]) T [main=Main]: {Main};",
        &["'size'", "not declared"],
    );
}

#[test]
fn test_parameter_values_must_match_its_type() {
    assert_test_decl_error(
        "test param (fast in [1, 2]) T [main=Main]: {Main};",
        &["'fast'", "bool"],
    );
}

#[test]
fn test_parameter_is_assigned_once() {
    assert_test_decl_error(
        "test param (n in [1], n in [2]) T [main=Main]: {Main};",
        &["'n'", "more than once"],
    );
}

#[test]
fn t_wise_coverage_cannot_exceed_the_parameter_count() {
    assert_test_decl_error(
        "test param (n in [1, 2], fast in [true]) (3 wise) T [main=Main]: {Main};",
        &["(3 wise)", "test 'T' has 2"],
    );
}

#[test]
fn t_wise_coverage_must_be_positive() {
    assert_test_decl_error(
        "test param (n in [1, 2]) (0 wise) T [main=Main]: {Main};",
        &["wise coverage", "0"],
    );
}

#[test]
fn assume_condition_must_be_bool() {
    assert_test_decl_error(
        "test param (n in [1, 2]) assume (n + 1) T [main=Main]: {Main};",
        &["assume condition", "bool"],
    );
}

// ---- Conditions and indexes through type aliases ----

#[test]
fn aliased_bool_and_int_work_as_condition_and_index() {
    assert_compiles(
        r#"
        type Flag = bool;
        type Index = int;
        machine Main {
            var done: Flag;
            var at: Index;
            var log: seq[int];
            start state S {
                entry {
                    log += (0, 7);
                    while (!done) { done = true; }
                    if (done) { assert log[at] == 7; }
                }
            }
        }
        "#,
    );
}

#[test]
fn int_is_not_a_condition() {
    assert_one_error(
        r#"
        machine Main {
            start state S {
                entry { if (1) { } }
            }
        }
        "#,
        &["if condition", "bool"],
    );
}

// ---- Error locations ----

#[test]
fn errors_name_the_file_they_are_in() {
    let errors = errors_in(&[
        ("a.p", "event Ping;\n"),
        (
            "b.p",
            "machine Main {\n  start state S {\n    entry { send this, Pong; }\n  }\n}\n",
        ),
    ]);
    assert_eq!(errors.len(), 1, "expected one error, got {errors:#?}");
    assert!(
        errors[0].starts_with("b.p:3:"),
        "{:?} should point into b.p, line 3",
        errors[0]
    );
}
