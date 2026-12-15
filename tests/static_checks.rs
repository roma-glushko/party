//! Focused static checks: each snippet isolates one check that upstream P
//! performs, next to valid programs proving the check rejects nothing correct.

use party::compiler::{SourceFile, lexer, parser::Parser, typecheck};

/// Lex, parse and type-check sources as the files of one program (as
/// `compiler::compile` does for a directory) and return every error message.
fn errors(sources: &[&str]) -> Vec<String> {
    let mut programs = Vec::new();
    let mut files = Vec::new();
    for (index, src) in sources.iter().enumerate() {
        let tokens = lexer::lex_file(src, index).expect("lex");
        match Parser::new(tokens, src.to_string()).parse_program() {
            Ok(program) => programs.push(program),
            Err(e) => return vec![format!("Parse error: {e}")],
        }
        files.push(SourceFile {
            path: format!("{index}.p").into(),
            text: src.to_string(),
        });
    }
    match typecheck::check_program(&programs, &files) {
        Ok(()) => Vec::new(),
        Err(errs) => errs.into_iter().map(|e| e.message).collect(),
    }
}

fn assert_ok(sources: &[&str]) {
    let errs = errors(sources);
    assert!(
        errs.is_empty(),
        "expected no errors, got:\n{}",
        errs.join("\n")
    );
}

fn assert_single_error(sources: &[&str], expected: &str) {
    let errs = errors(sources);
    assert!(
        errs.len() == 1 && errs[0].contains(expected),
        "expected exactly one error containing {expected:?}, got:\n{}",
        errs.join("\n")
    );
}

// ---- Integer literals are 32-bit, as in P, and never replaced by a default ----

#[test]
fn int_literal_above_i32_max_is_rejected() {
    assert_single_error(
        &["machine Main { start state S { entry { var a: int; a = 2147483648; } } }"],
        "value '2147483648' is out of range for type 'int'",
    );
}

#[test]
fn int_literal_beyond_i64_is_rejected_instead_of_becoming_zero() {
    assert_single_error(
        &["machine Main { start state S { entry { var a: int; a = 99999999999999999999; } } }"],
        "is out of range for type 'int'",
    );
}

#[test]
fn int_literals_within_i32_are_accepted() {
    assert_ok(&[
        "machine Main { start state S { entry { var a: int; a = 2147483647; a = -2147483647; } } }",
    ]);
}

#[test]
fn enum_value_out_of_range_is_rejected() {
    assert_single_error(
        &["enum E { A = 2147483648 }\nmachine Main { start state S { } }"],
        "is out of range for type 'int'",
    );
}

#[test]
fn param_value_out_of_range_is_rejected() {
    // The sign is a separate token: -2147483648 overflows like in P.
    assert_single_error(
        &[r#"
        param g: int;
        machine Main { start state S { } }
        test param (g in [1, -2147483648]) T [main=Main]: { Main };
        "#],
        "is out of range for type 'int'",
    );
}

#[test]
fn twise_count_out_of_range_is_rejected() {
    assert_single_error(
        &[r#"
        param g: int;
        machine Main { start state S { } }
        test param (g in [1, 2]) (99999999999 wise) T [main=Main]: { Main };
        "#],
        "is out of range for type 'int'",
    );
}

#[test]
fn float_base_exp_literal_parts_are_checked() {
    assert_ok(&["machine Main { start state S { entry { var f: float; f = float(15, 2); } } }"]);
    assert_single_error(
        &["machine Main { start state S { entry { var f: float; f = float(99999999999, 2); } } }"],
        "value '99999999999' is out of range for type 'int'",
    );
    assert_single_error(
        &["machine Main { start state S { entry { var f: float; f = float(x, 2); } } }"],
        "expected integer",
    );
}

// ---- receive: case events must be declared ----

#[test]
fn receive_case_with_undeclared_event_is_rejected() {
    assert_single_error(
        &["machine Main { start state S { entry { receive { case Undeclared: { } } } } }"],
        "unknown event 'Undeclared'",
    );
}

#[test]
fn receive_cases_with_declared_and_builtin_events_are_accepted() {
    assert_ok(&[r#"
        event E: int;
        machine Main {
          start state S {
            entry {
              receive {
                case E: (x: int) { }
                case null: { }
              }
            }
          }
        }
        "#]);
}

#[test]
fn receive_case_event_declared_in_another_file_is_accepted() {
    // Checked after every file is registered (the pitfall reverted in bbbc2a1).
    assert_ok(&[
        "machine Main { start state S { entry { receive { case E: { } } } } }",
        "event E;",
    ]);
}

// ---- new: the machine or interface must exist ----

#[test]
fn new_of_unknown_machine_in_expression_is_rejected() {
    assert_single_error(
        &["machine Main { start state S { entry { var m: machine; m = new Unknown(); } } }"],
        "unknown machine/interface 'Unknown'",
    );
}

#[test]
fn new_of_unknown_machine_with_payload_reports_only_the_unknown_name() {
    // No follow-on "does not accept a payload" error, in either form.
    assert_single_error(
        &["machine Main { start state S { entry { var m: machine; m = new Unknown(1); } } }"],
        "unknown machine/interface 'Unknown'",
    );
    assert_single_error(
        &["machine Main { start state S { entry { new Unknown(1); } } }"],
        "unknown machine/interface 'Unknown'",
    );
}

#[test]
fn new_of_machines_and_interfaces_is_accepted() {
    assert_ok(&[r#"
        event E1;
        interface I(int) receives E1;
        machine Worker { start state S { entry (x: int) { } } }
        machine Main {
          start state S {
            entry {
              var w: machine;
              w = new Worker(1);
              new Worker(2);
              w = new I(3);
            }
          }
        }
        "#]);
}

// ---- Function calls: argument count and types ----

const HELPER: &str = "fun helper(a: int, b: int): int { return a + b; }";

#[test]
fn function_argument_type_mismatch_is_rejected() {
    assert_single_error(
        &[
            HELPER,
            r#"machine Main { start state S { entry { var x: int; x = helper(1, "str"); } } }"#,
        ],
        "function 'helper' argument 'b' type mismatch: expected int, got string",
    );
}

#[test]
fn function_call_statement_checks_argument_count_and_types() {
    assert_single_error(
        &[
            HELPER,
            "machine Main { start state S { entry { helper(1); } } }",
        ],
        "function 'helper' expects 2 arguments, got 1",
    );
    assert_single_error(
        &[
            HELPER,
            "machine Main { start state S { entry { helper(1, true); } } }",
        ],
        "argument 'b' type mismatch",
    );
}

#[test]
fn well_typed_calls_are_accepted() {
    assert_ok(&[r#"
        type Id = int;
        enum Color { Red, Green }
        fun takes_any(v: any) { }
        fun takes_id(i: Id) { }
        fun takes_int(i: int) { }
        fun takes_color(c: Color) { }
        fun takes_machine(m: machine) { }
        fun takes_pair(p: (a: int, b: bool)) { }
        fun takes_seq(s: seq[int]) { }
        machine Main {
          var id: Id;
          var s: seq[int];
          start state S {
            entry {
              takes_any(1);
              takes_any("s");
              takes_id(1);
              takes_int(id);
              takes_color(Red);
              takes_machine(this);
              takes_machine(null);
              takes_pair((a = 1, b = true));
              takes_seq(s);
            }
          }
        }
        "#]);
}

#[test]
fn calls_with_typedefs_declared_later_or_in_another_file_are_accepted() {
    // Parameter types resolve once every declaration is registered.
    assert_ok(&[r#"
        fun f(x: Later): bool { return true; }
        machine Main { start state S { entry { var b: bool; b = f(1); f(2); } } }
        type Later = int;
        "#]);
    assert_ok(&[
        "fun g(x: Elsewhere) { }\nmachine Main { start state S { entry { g(1); } } }",
        "type Elsewhere = int;",
    ]);
}

#[test]
fn calls_resolve_machine_methods_before_global_functions() {
    // Same name, different signatures: each call must use its own scope.
    assert_ok(&[r#"
        fun describe(n: int): string { return "global"; }
        machine A {
          fun describe(s: string): string { return s; }
          start state S { entry { var r: string; r = describe("method"); } }
        }
        machine B {
          fun describe(b: bool): string { return "b"; }
          start state S { entry { describe(true); } }
        }
        machine Main {
          start state S { entry { var r: string; r = describe(42); } }
        }
        "#]);
}

// ---- goto: the payload must match the target state's entry ----

#[test]
fn goto_with_payload_to_state_whose_entry_takes_none_is_rejected() {
    assert_single_error(
        &["machine Main { start state S { entry { goto T, 1; } } state T { entry { } } }"],
        "goto 'T' provides a payload but the state's entry takes none",
    );
    // A state without any entry takes no payload either.
    assert_single_error(
        &["machine Main { start state S { entry { goto T, 1; } } state T { } }"],
        "goto 'T' provides a payload but the state's entry takes none",
    );
}

#[test]
fn goto_payload_type_mismatch_is_rejected() {
    assert_single_error(
        &[
            r#"machine Main { start state S { entry { goto T, "s"; } } state T { entry (x: int) { } } }"#,
        ],
        "goto 'T' payload type mismatch: expected int, got string",
    );
}

#[test]
fn goto_with_several_values_is_rejected() {
    // An entry takes at most one parameter, so P counts values rather than packing a tuple.
    assert_single_error(
        &[
            "machine Main { start state S { entry { goto T, 1, 2; } } state T { entry (x: int) { } } }",
        ],
        "goto 'T' takes one payload of type int, got 2 values",
    );
}

#[test]
fn goto_payloads_matching_the_entry_are_accepted() {
    // Includes a named entry that is a global function declared after the machine.
    // The `on ... goto` transitions keep Party's separate named-entry rule quiet
    // (see the ignored test below).
    assert_ok(&[r#"
        event eFlag: bool;
        event eNum: int;
        machine Main {
          fun own_entry(b: bool) { }
          start state S {
            entry {
              if ($) { goto A, 1; }
              if ($) { goto B, true; }
              if ($) { goto D, 5; }
              goto C;
            }
            on eFlag goto B;
            on eNum goto D;
          }
          state A { entry (x: int) { } }
          state B { entry own_entry; }
          state C { }
          state D { entry later_entry; }
        }
        fun later_entry(x: int) { }
        "#]);
}

#[test]
fn state_with_parameterized_named_entry_reached_only_by_goto_is_accepted() {
    // P checks the payload of each transition into the state; a goto statement
    // carrying the payload is all this state needs.
    assert_ok(&[r#"
        machine Main {
          fun on_enter(b: bool) { }
          start state S { entry { goto B, true; } }
          state B { entry on_enter; }
        }
        "#]);
}

// ---- Transitions: what an event carries must suit what receives it ----
// As P's ValidateTransitions: the function an `on E do` runs, the entry of the
// state an `on E goto` enters, and the function its `with` names.

#[test]
fn goto_handler_payload_must_suit_the_target_entry() {
    assert_single_error(
        &["
        event eNum: int;
        machine Main {
            start state S { on eNum goto T; }
            state T { entry (s: string) { } }
        }
        "],
        "event 'eNum' payload type mismatch: the entry of state 'T' expects string, got int",
    );
}

#[test]
fn handler_payload_must_suit_the_function_that_receives_it() {
    let errs = errors(&["
        event eNum: int;
        event eStr: string;
        machine Main {
            fun takes_string(s: string) { }
            start state S {
                on eNum do takes_string;
                on eStr do (n: int) { }
            }
            state T { on eNum goto S with takes_string; }
        }
    "]);
    assert_eq!(
        errs,
        [
            "event 'eNum' payload type mismatch: function 'takes_string' expects string, got int",
            "event 'eStr' payload type mismatch: the handler expects int, got string",
            "event 'eNum' payload type mismatch: function 'takes_string' expects string, got int",
        ]
    );
}

#[test]
fn event_without_payload_carries_null() {
    let program = |param: &str| {
        format!(
            "event eGo;
             machine Main {{
                 start state S {{ on eGo goto T; }}
                 state T {{ entry ({param}) {{ }} }}
             }}"
        )
    };
    assert_ok(&[&program("m: machine")]);
    assert_single_error(
        &[&program("n: int")],
        "the entry of state 'T' expects int, got null",
    );
}

#[test]
fn receivers_that_suit_the_payload_are_accepted() {
    assert_ok(&["
        type tReq = (id: int, from: machine);
        event eReq: tReq;
        event eOne: (int);
        machine Main {
            fun handle(r: tReq) { }
            start state S {
                on eReq do handle;
                on eOne goto T;
            }
            state T {
                entry (n: int) { }
                on eReq goto S;
            }
        }
    "]);
}

// ---- Spec monitors: each forbidden operation is reported once ----

#[test]
fn forbidden_operations_in_spec_monitors_are_reported_once() {
    let errs = errors(&[r#"
        event E;
        spec Watcher observes E {
          start state S {
            on E do {
              receive { case E: { } }
            }
          }
        }
        machine Main { start state S { } }
        "#]);
    let receive_errors: Vec<_> = errs
        .iter()
        .filter(|e| e.contains("cannot use receive"))
        .collect();
    assert_eq!(receive_errors.len(), 1, "errors:\n{}", errs.join("\n"));
    assert!(
        receive_errors[0].contains("spec machine 'Watcher'"),
        "errors:\n{}",
        errs.join("\n")
    );
}

#[test]
fn forbidden_operation_reached_through_a_call_from_a_spec_monitor_is_reported() {
    let errs = errors(&[r#"
        event E;
        fun notify(m: machine) { send m, E; }
        spec Watcher observes E {
          start state S { on E do { notify(null); } }
        }
        machine Main { start state S { } }
        "#]);
    assert!(
        errs.iter()
            .any(|e| e.contains("cannot call 'notify', which can send")),
        "errors:\n{}",
        errs.join("\n")
    );
}

#[test]
fn forbidden_operation_in_spec_monitor_exit_handler_is_reported() {
    let errs = errors(&[r#"
        event E;
        spec Watcher observes E {
          start state S { exit { announce E; } }
        }
        machine Main { start state S { } }
        "#]);
    assert_eq!(errs.len(), 1, "errors:\n{}", errs.join("\n"));
    assert!(
        errs[0].contains("cannot announce events"),
        "errors:\n{}",
        errs.join("\n")
    );
}

#[test]
fn spec_monitor_calling_a_recursive_function_is_checked_once_per_call_chain() {
    // Following such calls used to overflow the stack.
    assert_ok(&[r#"
        event E;
        fun countdown(n: int) { if (n > 0) { countdown(n - 1); } }
        spec Watcher observes E { start state S { on E do { countdown(3); } } }
        machine Main { start state S { } }
        "#]);
    assert_single_error(
        &[r#"
        event E;
        fun notify_all(m: machine, n: int) { send m, E; if (n > 0) { notify_all(m, n - 1); } }
        spec Watcher observes E { start state S { on E do { notify_all(null, 2); } } }
        machine Main { start state S { } }
        "#],
        "spec machine 'Watcher' cannot call 'notify_all', which can send",
    );
}

#[test]
fn errors_come_in_declaration_order_on_every_run() {
    // Within a check, errors about machines and states follow the source, so a
    // program gets the same errors in the same order every time.
    let source = "
        event eX;
        machine A { state S { } }
        machine B { start state S { on eNope goto T; } }
        machine C { state S { } }
        machine D { start state S { on eX goto Gone; } state T { defer eMissing; } }
        machine E { state S { } }
        machine F { state S { } }
    ";
    let expected = [
        "machine 'A' does not have a start state",
        "state 'T' referenced in transition from 'S' on event 'eNope' does not exist in machine 'B'",
        "machine 'C' does not have a start state",
        "state 'Gone' referenced in transition from 'S' on event 'eX' does not exist in machine 'D'",
        "machine 'E' does not have a start state",
        "machine 'F' does not have a start state",
        "unknown event 'eNope' in handler of state 'S' in machine 'B'",
        "unknown event 'eMissing' in defer of state 'T' in machine 'D'",
    ];
    for _ in 0..5 {
        assert_eq!(errors(&[source]), expected);
    }
}

// ---- Declaration order: a type may name what is declared after it, as in P ----

#[test]
fn typedef_may_name_a_machine_declared_after_it() {
    // The shape of upstream's Tutorial/1_ClientServer.
    assert_ok(&[
        "type tReq = (source: Client, amount: int);
         event eReq: tReq;
         machine Server { start state S { on eReq do (req: tReq) { } } }",
        "machine Client {
             var server: Server;
             start state S { entry { send server, eReq, (source = this, amount = 1); } }
         }",
    ]);
}

#[test]
fn types_may_name_typedefs_declared_after_them() {
    assert_ok(&["
        event eMoved: (dest: tPoint, steps: int);
        machine Main {
            var at: tPoint;
            start state S { entry { at.x = 1; at = Moved(at); send this, eMoved, (dest = at, steps = 1); } }
        }
        fun Moved(p: tPoint): tPosition { return p; }
        type tPosition = tPoint;
        type tPoint = (x: int, y: int);
    "]);
}

#[test]
fn start_entry_may_name_a_function_declared_after_the_machine() {
    let program = |arg: &str| {
        format!(
            "machine Main {{ start state S {{ entry {{ new Worker({arg}); }} }} }}
             machine Worker {{ start state S {{ entry Init; }} }}
             fun Init(n: int) {{ }}"
        )
    };
    assert_ok(&[&program("3")]);
    // The payload is checked against the function's parameter, not skipped.
    assert_single_error(&[&program("\"three\"")], "expects payload int, got string");
}

#[test]
fn typedef_that_names_itself_is_rejected() {
    for source in [
        "type A = A;",
        "type A = B; type B = A;",
        "type T = (n: int, next: T);",
    ] {
        let program = format!("{source}\nmachine Main {{ start state S {{ }} }}");
        assert_single_error(&[&program], "circular type definition");
    }
}

// ---- Typedefs: an alias stands for its type ----

#[test]
fn aliases_of_bool_and_int_are_accepted_where_those_are_required() {
    // The shape of upstream's Tutorial/6_Raft, which indexes with `type LogIndex = int;`.
    assert_ok(&["
        type Flag = bool;
        type Index = int;
        machine Main {
            var f: Flag;
            var i: Index;
            var s: seq[int];
            start state S {
                entry {
                    s += (0, 1);
                    assert f, \"f\";
                    assume !f;
                    i = s[i];
                }
            }
        }
    "]);
}

#[test]
fn aliases_of_other_types_are_still_rejected_there() {
    let errs = errors(&["
        type Index = int;
        type Name = string;
        machine Main {
            var i: Index;
            var n: Name;
            var b: bool;
            var s: seq[int];
            start state S { entry { assert i; assume n; i = s[n]; b = !i; } }
        }
    "]);
    assert_eq!(
        errs,
        [
            "assert condition must be bool",
            "assume condition must be bool",
            "sequence index must be int, got Name",
            "unary '!' requires bool, got Index",
        ]
    );
}

// ---- Conditions: `if` and `while` need a bool, as in P ----

#[test]
fn conditions_that_are_not_bool_are_rejected() {
    let errs = errors(&["
        type Count = int;
        machine Main {
            var i: int;
            var c: Count;
            var s: string;
            start state S { entry { if (i) { } while (c) { } if (s) { } else { } } }
        }
    "]);
    assert_eq!(
        errs,
        [
            "if condition must be bool, got int",
            "while condition must be bool, got Count",
            "if condition must be bool, got string",
        ]
    );
}

#[test]
fn conditions_that_are_bool_are_accepted() {
    assert_ok(&["
        type Flag = bool;
        fun Ready(): bool { return true; }
        machine Main {
            var b: bool;
            var f: Flag;
            var n: int;
            start state S { entry { if (b) { } while (f && n < 3) { n = n + 1; } if (Ready()) { } } }
        }
    "]);
}

// ---- Type names: a type must name a declaration, as in P ----

#[test]
fn type_names_that_name_no_declaration_are_rejected() {
    // Each is reported once where it is written, though some are resolved twice.
    let errs = errors(&["
        type tPair = (first: tMissing, second: int);
        event eData: tPayload;
        fun F(x: tParam): tResult;
        fun G() { var y: tLocal; }
        fun H() { var a: any; a = default(tDefault); a = a as tCast; }
        machine Main {
            var field: seq[tField];
            start state S { }
        }
    "]);
    let missing = |name: &str| {
        format!("could not find enum, typedef, event set, machine, or interface '{name}'")
    };
    assert_eq!(
        errs,
        [
            missing("tMissing"),
            missing("tPayload"),
            missing("tParam"),
            missing("tResult"),
            missing("tField"),
            missing("tLocal"),
            missing("tDefault"),
            missing("tCast"),
        ]
    );
}

#[test]
fn type_names_may_name_any_declaration_p_accepts_as_a_type() {
    assert_ok(&["
        enum tColor { Red, Green }
        type tAlias = int;
        type tForeign;
        event eNote;
        eventset esNotes = { eNote };
        interface IMain() receives eNote;
        machine Main {
            var color: tColor;
            var alias: tAlias;
            var foreign: tForeign;
            var self_ref: Main;
            var interface_ref: IMain;
            var event_set: esNotes;
            var event_ref: eNote;
            start state S { }
        }
    "]);
}

// ---- Assignments: only a variable can be assigned, as in P ----

#[test]
fn assigning_a_name_that_is_not_declared_is_rejected() {
    // Each form of assignment needs a declared variable, as reading one does.
    let errs = errors(&["
        fun F() { x = 1; y += (0, 1); z.f = 1; }
        machine Main { start state S { } }
    "]);
    assert_eq!(
        errs,
        [
            "undefined variable 'x'",
            "undefined variable 'y'",
            "undefined variable 'z'"
        ]
    );
}

#[test]
fn assigning_a_global_param_is_rejected() {
    assert_single_error(
        &["
        param g: int;
        machine Main { start state S { entry { g = 2; } } }
        "],
        "cannot modify global param 'g'",
    );
}

#[test]
fn assigning_locals_parameters_and_fields_is_accepted() {
    assert_ok(&["
        machine Main {
            var count: int;
            var items: seq[int];
            fun Add(n: int) {
                var total: int;
                total = n;
                n = total;
                count = count + n;
                items += (0, n);
            }
            start state S { entry (first: int) { first = first + 1; Add(first); } }
        }
    "]);
}
