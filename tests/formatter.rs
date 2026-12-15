use std::path::Path;

use party::compiler::ast::{Program, StateBodyItem, Stmt, TopDecl};
use party::compiler::formatter::format_expr;

fn format_source(source: &str) -> String {
    let tokens = party::compiler::lexer::lex(source).expect("lex failed");
    let mut parser = party::compiler::parser::Parser::new(tokens, source.to_string());
    let program = parser.parse_program().expect("parse failed");
    party::compiler::formatter::format_program_with_source(&program, source).expect("format failed")
}

fn try_parse(source: &str) -> Option<Program> {
    let tokens = party::compiler::lexer::lex(source).ok()?;
    party::compiler::parser::Parser::new(tokens, source.to_string())
        .parse_program()
        .ok()
}

/// Format `source`, or `None` if it does not parse.
fn try_format(source: &str) -> Option<String> {
    let program = try_parse(source)?;
    party::compiler::formatter::format_program_with_source(&program, source).ok()
}

/// The comments of `source` as (byte offset, text), read from the gaps between the lexer's
/// tokens: the lexer skips nothing but whitespace and comments.
fn comments_of(source: &str) -> Vec<(usize, String)> {
    let tokens = party::compiler::lexer::lex(source).expect("lex failed");
    let mut gaps = Vec::new();
    let mut pos = 0;
    for tok in &tokens {
        gaps.push((pos, tok.span.start));
        pos = tok.span.end;
    }
    gaps.push((pos, source.len()));

    let mut comments = Vec::new();
    for (from, to) in gaps {
        let gap = &source[from..to];
        let mut i = 0;
        while let Some(k) = gap[i..].find('/') {
            let start = i + k;
            let rest = &gap[start..];
            let len = if rest.starts_with("//") {
                rest.find(['\r', '\n']).unwrap_or(rest.len())
            } else {
                rest[2..].find("*/").map_or(rest.len(), |end| end + 4)
            };
            comments.push((from + start, rest[..len].to_string()));
            i = start + len;
        }
    }
    comments
}

/// The trimmed comment texts of `source`, sorted: the multiset of its comments.
fn comment_texts(source: &str) -> Vec<String> {
    let mut texts: Vec<String> = comments_of(source)
        .into_iter()
        .map(|(_, t)| t.trim().to_string())
        .collect();
    texts.sort();
    texts
}

/// Every `//` comment in `source` is followed by a newline.
fn line_comments_end_lines(source: &str) -> bool {
    comments_of(source)
        .iter()
        .filter(|(_, text)| text.starts_with("//"))
        .all(|(start, text)| source[start + text.len()..].starts_with('\n'))
}

/// Format `source` and check the round-trip properties: the output re-parses, formatting it
/// again changes nothing, and the comments are the same.
fn format_checked(source: &str) -> String {
    let output = format_source(source);
    assert_eq!(
        format_source(&output),
        output,
        "formatting is not idempotent:\n{output}"
    );
    assert_eq!(
        comment_texts(&output),
        comment_texts(source),
        "comments changed:\n{output}"
    );
    assert!(
        line_comments_end_lines(&output),
        "`//` comment not followed by a newline:\n{output}"
    );
    output
}

// ---- Style convention tests ----

#[test]
fn style_2_space_indent() {
    let input = "machine M { var x: int; start state S { entry { x = 0; } } }";
    let output = format_source(input);
    assert!(
        output.contains("  start state"),
        "expected 2-space indent, got:\n{output}"
    );
    assert!(
        output.contains("    entry"),
        "expected 4-space (2x2) indent for entry"
    );
}

#[test]
fn style_no_space_before_colon_in_params() {
    let input = "event E; machine M { start state S { on E do (x: int) { } } }";
    let output = format_source(input);
    assert!(
        output.contains("(x: int)"),
        "no space before colon in params: {output}"
    );
}

#[test]
fn style_no_space_before_colon_in_event_payload() {
    let output = format_source("event E: any;");
    assert_eq!(output.trim(), "event E: any;");
}

#[test]
fn style_blank_line_before_on_handlers() {
    let input = r#"
event E;
machine M { start state S {
entry { }
on E goto S;
} }
"#;
    let output = format_source(input);
    // Blank line between entry and on-handler
    assert!(
        output.contains("}\n\n    on E"),
        "expected blank line before on handler:\n{output}"
    );
}

#[test]
fn style_short_handler_inline() {
    let input = "event E; machine M { start state S { on E do (x: any) { } } }";
    let output = format_source(input);
    assert!(
        output.contains("on E do (x: any) { }"),
        "short handler should be inline:\n{output}"
    );
}

#[test]
fn only_empty_bodies_stay_on_one_line() {
    // Whatever its statement, a body that does something gets lines of its own.
    let input = "\
event E;
machine M {
  var x: int;
  start state S {
    entry { x = 0; }
    on E do { Reset(); }
    exit { }
  }
  fun Reset() { x = 0; }
}
";
    let expected = "\
event E;

machine M {
  var x: int;

  start state S {
    entry {
      x = 0;
    }

    on E do {
      Reset();
    }
    exit { }
  }

  fun Reset() {
    x = 0;
  }
}
";
    assert_eq!(format_checked(input), expected);
}

#[test]
fn style_named_tuple_no_trailing_comma() {
    let input = "machine M { start state S { entry { send this, E, (s = null); } } } event E: any;";
    let output = format_source(input);
    assert!(
        output.contains("(s = null)"),
        "no trailing comma for single-field named tuple:\n{output}"
    );
}

// ---- The user's exact expected output ----

#[test]
fn style_user_example() {
    let input = r#"
event ev: any;
machine Main { start state Init {
entry { send this, ev, (s = null); }
on ev do (x: any) { }
} }
"#;
    let output = format_source(input);
    let expected = "\
event ev: any;

machine Main {
  start state Init {
    entry {
      send this, ev, (s = null);
    }

    on ev do (x: any) { }
  }
}
";
    assert_eq!(
        output, expected,
        "output doesn't match expected style:\n{output}"
    );
}

// ---- Basic declaration formatting ----

#[test]
fn format_simple_event() {
    assert_eq!(
        format_source("event   Ping :  machine ;").trim(),
        "event Ping: machine;"
    );
}

#[test]
fn format_event_no_payload() {
    assert_eq!(format_source("event  Unit ;").trim(), "event Unit;");
}

#[test]
fn format_enum() {
    assert_eq!(
        format_source("enum  Foo  {  A , B,  C  }").trim(),
        "enum Foo { A, B, C }"
    );
}

#[test]
fn format_numbered_enum() {
    assert_eq!(
        format_source("enum  Foo  {  X=1, Y = 0 }").trim(),
        "enum Foo { X = 1, Y = 0 }"
    );
}

#[test]
fn format_typedef() {
    assert_eq!(
        format_source("type  MyType = (a:  int ,  b: bool) ;").trim(),
        "type MyType = (a: int, b: bool);"
    );
}

#[test]
fn format_foreign_type() {
    assert_eq!(format_source("type  tFloat ;").trim(), "type tFloat;");
}

#[test]
fn format_eventset_decl() {
    assert_eq!(
        format_source("eventset  ES = { E1 , E2 } ;").trim(),
        "eventset ES = { E1, E2 };"
    );
}

#[test]
fn format_interface_decl() {
    let output = format_source("interface  I1( int )  receives E1, E2 ;");
    assert_eq!(output.trim(), "interface I1(int) receives E1, E2;");
}

#[test]
fn format_global_param() {
    assert_eq!(
        format_source("param  g1 , g2 : int ;").trim(),
        "param g1, g2: int;"
    );
}

// ---- Machine / State formatting ----

#[test]
fn format_simple_machine() {
    let input = r#"
event E;
machine  Main {
var  x : int ;
start  state  Init {
entry { x = 0 ; }
on E goto  Init ;
}
}
"#;
    let output = format_source(input);
    let expected = "\
event E;

machine Main {
  var x: int;

  start state Init {
    entry {
      x = 0;
    }

    on E goto Init;
  }
}
";
    assert_eq!(output, expected);
}

#[test]
fn format_spec_monitor() {
    let input = "event E; event F;\nspec M observes E, F { start cold state Init { on E do { assert true; } on F goto Done; } state Done { } }";
    let output = format_source(input);
    assert!(output.contains("spec M observes E, F {"));
    assert!(output.contains("start cold state Init {"));
    assert!(output.contains("on F goto Done;"));
}

#[test]
fn format_hot_cold_states() {
    let input = "event E; spec M observes E { start cold state Good { on E goto Bad; } hot state Bad { on E goto Good; } }";
    let output = format_source(input);
    assert!(output.contains("start cold state Good {"));
    assert!(output.contains("hot state Bad {"));
}

#[test]
fn format_defer_ignore() {
    let input = "event E; event F; event G; machine M { start state S { defer E, F; ignore G; } }";
    let output = format_source(input);
    assert!(output.contains("defer E, F;"));
    assert!(output.contains("ignore G;"));
}

#[test]
fn format_entry_with_payload() {
    let output = format_source(
        "event E: int; machine M { start state S { entry (payload: int) { assert payload == 0; } on E goto S; } }",
    );
    assert!(output.contains("entry (payload: int) {"));
}

#[test]
fn format_named_entry_function() {
    let output = format_source("machine M { start state S { entry myFunc; } fun myFunc() { } }");
    assert!(output.contains("entry myFunc;"));
}

#[test]
fn format_exit_handler() {
    let output = format_source("machine M { start state S { exit { } } }");
    assert!(output.contains("exit { }"));
}

#[test]
fn format_on_event_do_named() {
    let output = format_source(
        "event E; machine M { start state S { on E do myHandler; } fun myHandler() { } }",
    );
    assert!(output.contains("on E do myHandler;"));
}

#[test]
fn format_goto_with_named() {
    let output = format_source(
        "event E; machine M { start state S { on E goto T with myFunc; } state T {} fun myFunc() {} }",
    );
    assert!(output.contains("on E goto T with myFunc;"));
}

#[test]
fn format_multiple_events_on_handler() {
    let output = format_source("event E; event F; machine M { start state S { on E, F goto S; } }");
    assert!(output.contains("on E, F goto S;"));
}

#[test]
fn format_machine_receives_sends() {
    let output =
        format_source("event E; event F; machine M receives E, F; sends E; { start state S {} }");
    assert!(output.contains("receives E, F;"));
    assert!(output.contains("sends E;"));
}

// ---- Function formatting ----

#[test]
fn format_function() {
    let output = format_source(
        "machine M { start state S { } fun  foo ( x : int ,  y: bool ) : int { var  z : int ; z = x + 1; return  z ; } }",
    );
    assert!(output.contains("fun foo(x: int, y: bool): int {"));
    assert!(output.contains("var z: int;"));
    assert!(output.contains("return z;"));
}

#[test]
fn format_function_no_return_type() {
    let output = format_source("machine M { start state S {} fun doStuff(x: int) { } }");
    assert!(output.contains("fun doStuff(x: int) {"));
    assert!(!output.contains("doStuff(x: int):"));
}

#[test]
fn format_function_no_params() {
    let output = format_source("machine M { start state S {} fun doStuff(): int { return 0; } }");
    assert!(output.contains("fun doStuff(): int {"));
}

#[test]
fn format_machine_ending_with_function() {
    let output = format_source(
        "machine M { var x: int; start state S { entry { Bump(); } } fun Bump() { x = x + 1; } }",
    );
    assert!(
        output.ends_with("    x = x + 1;\n  }\n}\n"),
        "machine should close right after its last function:\n{output}"
    );
}

// ---- Statement formatting ----

#[test]
fn format_send_raise_goto() {
    let output = format_source(
        "event E: int; machine M { start state S { entry { send this, E, 42; raise E, 1; goto S, 10; } } }",
    );
    assert!(output.contains("send this, E, 42;"));
    assert!(output.contains("raise E, 1;"));
    assert!(output.contains("goto S, 10;"));
}

#[test]
fn format_if_while_foreach() {
    let output = format_source(
        "machine M { var s: seq[int]; start state S { entry { if ( true ) { } else { } while ( false ) { } foreach ( x in s ) { } } } }",
    );
    assert!(output.contains("if (true) {"));
    assert!(output.contains("} else {"));
    assert!(output.contains("while (false) {"));
    assert!(output.contains("foreach (x in s) {"));
}

#[test]
fn format_collection_ops() {
    let output = format_source(
        "machine M { var s: seq[int]; var m: map[int,int]; var st: set[int]; start state S { entry { s += (0, 1); st += (5); m[1] = 2; } } }",
    );
    assert!(output.contains("s += (0, 1);"));
    assert!(output.contains("st += (5);"));
    assert!(output.contains("m[1] = 2;"));
}

#[test]
fn format_named_tuple_expr() {
    let output = format_source(
        "machine M { var t: (a: int, b: bool); start state S { entry { t = ( a =  1  , b = true ) ; } } }",
    );
    assert!(output.contains("t = (a = 1, b = true);"));
}

#[test]
fn format_receive() {
    let output = format_source(
        "event E: int; event F; machine M { start state S { entry { receive { case E: ( p : int ) { } case F: { } } } } }",
    );
    assert!(output.contains("receive {"));
    assert!(output.contains("case E : (p: int) { }"));
    assert!(output.contains("case F : { }"));
}

#[test]
fn format_announce() {
    let output =
        format_source("event E: int; machine M { start state S { entry { announce E, 42; } } }");
    assert!(output.contains("announce E, 42;"));
}

#[test]
fn format_raise_halt() {
    let output = format_source("machine M { start state S { entry { raise halt; } } }");
    assert!(output.contains("raise halt;"));
}

#[test]
fn format_break_continue() {
    let output = format_source(
        "machine M { var s: seq[int]; start state S { entry { while (true) { break; } foreach (x in s) { continue; } } } }",
    );
    assert!(output.contains("break;"));
    assert!(output.contains("continue;"));
}

#[test]
fn format_return_no_value() {
    let output = format_source("machine M { start state S { entry { return; } } }");
    assert!(output.contains("return;"));
}

// ---- Expression formatting ----

#[test]
fn format_nondet_fairnondet() {
    let output = format_source("machine M { start state S { entry { if ($) { } if ($$) { } } } }");
    assert!(output.contains("if ($)"));
    assert!(output.contains("if ($$)"));
}

#[test]
fn format_choose_expr() {
    let output = format_source(
        "machine M { var x: int; start state S { entry { x = choose(); x = choose(10); } } }",
    );
    assert!(output.contains("x = choose();"));
    assert!(output.contains("x = choose(10);"));
}

#[test]
fn format_cast() {
    let output = format_source(
        "machine M { var x: int; var y: float; start state S { entry { y = x as float; } } }",
    );
    assert!(output.contains("y = x as float;"));
}

#[test]
fn format_format_string() {
    let output = format_source(
        r#"machine M { start state S { entry { print format("val = {0}", 42); } } }"#,
    );
    assert!(output.contains(r#"format("val = {0}", 42)"#));
}

#[test]
fn format_assert_with_message() {
    let output = format_source(
        r#"machine M { start state S { entry { assert x == 0, "must be zero"; } } }"#,
    );
    assert!(output.contains(r#"assert x == 0, "must be zero";"#));
}

#[test]
fn format_builtin_functions() {
    let output = format_source(
        "machine M { var m: map[int,int]; start state S { entry { var k: seq[int]; var sz: int; k = keys(m); sz = sizeof(m); } } }",
    );
    assert!(output.contains("keys(m)"));
    assert!(output.contains("sizeof(m)"));
}

#[test]
fn format_default_expr() {
    let output = format_source(
        "machine M { var s: seq[int]; start state S { entry { s = default(seq[int]); } } }",
    );
    assert!(output.contains("s = default(seq[int]);"));
}

#[test]
fn format_complex_expression() {
    let output = format_source(
        "machine M { var x: int; start state S { entry { x = (1 + 2) * 3; assert x > 0 && x < 100; } } }",
    );
    assert!(output.contains("(1 + 2) * 3;"));
    assert!(output.contains("x > 0 && x < 100;"));
}

#[test]
fn format_negation() {
    let output = format_source(
        "machine M { var x: int; start state S { entry { x = -1; assert !false; } } }",
    );
    assert!(output.contains("x = -1;"));
    assert!(output.contains("!false;"));
}

#[test]
fn format_nested_lvalue() {
    let output = format_source(
        "machine M { var t: (a: seq[int], b: int); start state S { entry { t.a[0] = 1; t.b = 2; } } }",
    );
    assert!(output.contains("t.a[0] = 1;"));
    assert!(output.contains("t.b = 2;"));
}

#[test]
fn format_in_operator() {
    let output = format_source(
        "machine M { var m: map[int,int]; start state S { entry { assert 1 in m; } } }",
    );
    assert!(output.contains("1 in m;"));
}

// ---- Module system ----

#[test]
fn format_module_test() {
    let output = format_source(
        "event E; machine Main { start state S {} } test MyTest [main = Main]: { Main }; implementation Impl [main = Main]: { Main };",
    );
    assert!(output.contains("test MyTest [main = Main]: { Main };"));
    assert!(output.contains("implementation Impl [main = Main]: { Main };"));
}

#[test]
fn format_parametric_test_keeps_params_assume_and_coverage() {
    let output = format_checked(
        "param n: int; param fast: bool; machine Main { start state S {} }\n\
         test param (n in [1,-2], fast in [true,false]) assume (n > 0 || fast) (2 wise) T [main=Main]: {Main};",
    );
    assert!(
        output.contains(
            "test param (n in [1, -2], fast in [true, false]) assume (n > 0 || fast) (2 wise) T [main = Main]: { Main };"
        ),
        "{output}"
    );
}

#[test]
fn format_pairwise_test_keeps_its_coverage() {
    let output = format_checked(
        "param a: int; param b: int; machine Main { start state S {} }\n\
         test param (a in [1, 2], b in [3, 4]) pairwise T [main = Main]: { Main };",
    );
    assert!(
        output
            .contains("test param (a in [1, 2], b in [3, 4]) pairwise T [main = Main]: { Main };"),
        "{output}"
    );
}

#[test]
fn format_refinement_test_keeps_refines() {
    let output = format_checked(
        "machine Main { start state S {} } module Abstract = { Main };\n\
         test T [main = Main]: { Main } refines Abstract;",
    );
    assert!(
        output.contains("test T [main = Main]: { Main } refines Abstract;"),
        "{output}"
    );
}

#[test]
fn format_module_compose() {
    let output = format_source(
        "event E; machine M { start state S {} } module Mod1 = { M }; implementation Impl [main = M]: (compose Mod1, Mod1);",
    );
    assert!(output.contains("module Mod1 = { M };"));
    assert!(output.contains("compose Mod1, Mod1"));
}

#[test]
fn format_module_bindings() {
    let output = format_source(
        "event E; machine M { start state S {} } module Mod = { M -> I1 , M -> I2 };",
    );
    assert!(output.contains("{ M -> I1, M -> I2 }"));
}

// ---- Structural tests ----

#[test]
fn format_preserves_blank_lines_between_kinds() {
    let input = "event E; event F; machine M { start state S {} } machine N { start state S {} }";
    let output = format_source(input);
    assert!(
        output.contains("event E;\nevent F;"),
        "events should be grouped"
    );
    assert!(
        output.contains("F;\n\nmachine M"),
        "blank line between events and machine"
    );
    assert!(
        output.contains("}\n\nmachine N"),
        "blank line between machines"
    );
}

#[test]
fn blank_lines_the_author_wrote_are_kept() {
    // Between declarations of one kind, between comment blocks, under a section divider, between
    // handlers, between groups of variables and inside bodies. A type and the events that carry
    // it stay together.
    let source = "\
// Copyright 2026 Example
// SPDX-License-Identifier: Apache-2.0

// What this file models, in one paragraph that is not about the first type.

// A request and the events that carry it.
type tRequest = (client: machine, call: int);
event eRequest: tRequest;
event eResponse: int;

fun Double(value: int): int {
  return value * 2;
}

// Triple is documented, and stands apart from Double.
fun Triple(value: int): int {
  return value * 3;
}

machine Server {
  var calls: int;

  // The last request, kept apart from the counter above.
  var last: tRequest;

  start state Serving {
    entry {
      calls = 0;
    }

    on eRequest do (request: tRequest) {
      var reply: int;

      // Step one: count the call.
      calls = calls + 1;
      last = request;

      // Step two: answer it.
      reply = Triple(Double(request.call));
      send request.client, eResponse, reply;
    }

    on eResponse do (value: int) {
      assert value >= 0;
    }
  }

  // --- Helpers ---

  fun Reset() {
    calls = 0;
  }
}

test tcOne [main = Server]: { Server };

test tcTwo [main = Server]: { Server };
";
    assert_eq!(format_checked(source), source);
}

#[test]
fn blank_lines_collapse_and_never_open_or_close_a_block() {
    let input = "


// header


event E;



event F;
machine M {

  var x: int;


  var y: int;

  start state S {

    on E do {

      x = 1;


      y = 2;

    }

  }

}


";
    let expected = "\
// header

event E;

event F;

machine M {
  var x: int;

  var y: int;

  start state S {
    on E do {
      x = 1;

      y = 2;
    }
  }
}
";
    assert_eq!(format_checked(input), expected);
}

#[test]
fn blank_lines_before_comments_that_end_a_block_or_the_file_are_kept() {
    let input = "\
machine M {
  start state S {
    entry {
      Work();

      // Nothing more to do.
    }

    on E do {

      // Only this comment.
    }
  }
}

// The end.
";
    let expected = "\
machine M {
  start state S {
    entry {
      Work();

      // Nothing more to do.
    }

    on E do {
      // Only this comment.
    }
  }
}

// The end.
";
    assert_eq!(format_checked(input), expected);
}

#[test]
fn blocks_stand_apart_from_their_neighbours() {
    // Machines, states and functions with a body get a blank line around them, and so does the
    // first handler after an entry or exit, even when the source has none.
    let input = "\
event E;
fun Helper() { Work(); }
fun Other() { Work(); }
machine M { var x: int; start state S { entry { Work(); } on E goto S; } fun F() { Work(); } }
type T = int;
fun Foreign(): int;
fun Foreign2(): int;
";
    let expected = "\
event E;

fun Helper() {
  Work();
}

fun Other() {
  Work();
}

machine M {
  var x: int;

  start state S {
    entry {
      Work();
    }

    on E goto S;
  }

  fun F() {
    Work();
  }
}

type T = int;
fun Foreign(): int;
fun Foreign2(): int;
";
    assert_eq!(format_checked(input), expected);
}

#[test]
fn line_breaks_inside_a_construct_are_kept() {
    // Declarations, headers and statements keep the lines the author split them into, each
    // continuation line indented as in the source.
    let source = "\
event eWrite: (sender: machine, id: int, key: int,
  value: int);

type tPair = (first: int,
  second: int);

fun Matches(stored: int, wanted: int,
  fallback: int): bool {
  return stored == wanted ||
    stored == fallback;
}

machine Store {
  var pending: map[int,
    seq[int]];

  start state Serving {
    on eWrite do (request: (sender: machine, id: int, key: int,
      value: int)) {
      if (request.key != 0 &&
          request.value != 0) {
        send request.sender, eWrite, (sender = this, id = request.id, key = request.key,
          value = request.value);
      }
      assert request.id >= 0, format(\"store {0} got a negative id {1} from {2}\",
        this, request.id, request.sender);
      send request.sender, eWrite, (
        sender = this,
        id = 1,
        key = 2,
        value = 3
      );
      if (request.id > 0)
        pending[request.id] = default(seq[int]);
    }
  }
}

test tcOneStore [main = Store]:
  assert WritesInOrder, NoLostWrite,
    ValuesConverge in
  { Store, Client };
";
    assert_eq!(format_checked(source), source);
}

#[test]
fn continuation_lines_keep_their_indentation_relative_to_the_first_line() {
    // Relative to the first line, an odd indentation rounds up to a whole step of two spaces, and
    // a tab reaches the next multiple of four columns.
    let input = "\
machine M {
    start state S {
        entry {
            send this, eRequest,
                1;
            assert true,
               \"odd\";
\t\t\tassert false,
\t\t\t\t\"tab\";
        }
    }
}
";
    let expected = "\
machine M {
  start state S {
    entry {
      send this, eRequest,
          1;
      assert true,
          \"odd\";
      assert false,
          \"tab\";
    }
  }
}
";
    assert_eq!(format_checked(input), expected);
}

#[test]
fn a_construct_whose_tokens_change_stays_on_one_line() {
    // The formatter adds the parentheses around what `-=` removes, so the printed tokens are not
    // the source's, and it cannot tell where the source's line breaks go.
    let input = "\
machine M {
  var s: set[int];
  start state S {
    entry {
      s -=
        1;
    }
  }
}
";
    let output = format_checked(input);
    assert!(output.contains("\n      s -= (1);\n"), "{output}");
}

#[test]
fn format_idempotent_on_testdata() {
    let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let file = testdata.join("Integration/Correct/PingPong/PingPong.p");
    let source = std::fs::read_to_string(&file).unwrap();
    let first = format_source(&source);
    let second = format_source(&first);
    assert_eq!(first, second, "Formatter is not idempotent");
}

#[test]
fn format_preserves_semantic_meaning() {
    let input = r#"
event Ping: machine; event Pong;
machine Main { var pongId: machine;
start state Init { entry { pongId = new PONG(); raise Pong; } on Pong goto Done; }
state Done {} }
machine PONG { start state S {} }
"#;
    let formatted = format_source(input);
    let tokens = party::compiler::lexer::lex(&formatted).expect("formatted should lex");
    let mut parser = party::compiler::parser::Parser::new(tokens, formatted.clone());
    parser.parse_program().expect("formatted should parse");
}

#[test]
fn format_all_parseable_testdata() {
    let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let mut count = 0;
    let mut critical = Vec::new();

    for entry in walkdir(&testdata) {
        if entry.extension().is_some_and(|e| e == "p") {
            let source = std::fs::read_to_string(&entry).unwrap();
            let tokens = match party::compiler::lexer::lex(&source) {
                Ok(t) => t,
                Err(_) => continue,
            };
            let mut parser = party::compiler::parser::Parser::new(tokens, source.to_string());
            let program = match parser.parse_program() {
                Ok(p) => p,
                Err(_) => continue,
            };
            count += 1;
            let Ok(formatted) =
                party::compiler::formatter::format_program_with_source(&program, &source)
            else {
                continue;
            };

            // Critical: formatted output must be re-parseable
            let tokens2 = match party::compiler::lexer::lex(&formatted) {
                Ok(t) => t,
                Err(e) => {
                    critical.push(format!("{}: re-lex: {e}", entry.display()));
                    continue;
                }
            };
            let mut parser2 = party::compiler::parser::Parser::new(tokens2, formatted.clone());
            if let Err(e) = parser2.parse_program() {
                critical.push(format!("{}: re-parse: {e}", entry.display()));
            }
        }
    }

    assert!(count > 300, "Expected 300+ files, got {count}");
    if !critical.is_empty() {
        panic!(
            "{} files produced unparseable output:\n{}",
            critical.len(),
            critical.join("\n")
        );
    }
}

fn walkdir(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    if dir.is_dir() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(walkdir(&path));
            } else {
                files.push(path);
            }
        }
    }
    files
}

// ---- Comments ----

#[test]
fn format_roundtrip_on_all_testdata() {
    let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let (mut checked, mut skipped) = (0, 0);
    let mut failures = Vec::new();

    for path in walkdir(&testdata) {
        if path.extension().is_none_or(|e| e != "p") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let Some(output) = try_format(&source) else {
            skipped += 1;
            continue;
        };
        checked += 1;

        let mut problems = Vec::new();
        match try_format(&output) {
            None => problems.push("output does not re-parse"),
            Some(again) => {
                if again != output {
                    problems.push("not idempotent");
                }
                if comment_texts(&output) != comment_texts(&source) {
                    problems.push("comments changed");
                }
                if !line_comments_end_lines(&output) {
                    problems.push("`//` comment not followed by a newline");
                }
            }
        }
        if !problems.is_empty() {
            let name = path.strip_prefix(&testdata).unwrap().display();
            failures.push(format!("{name}: {}", problems.join(", ")));
        }
    }

    println!("{checked} files checked, {skipped} skipped (do not parse)");
    assert!(
        checked > 300,
        "expected 300+ parseable files, got {checked}"
    );
    assert!(
        failures.is_empty(),
        "{} of {checked} files failed the round trip:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn comment_after_statement_stays_on_its_line() {
    // `//x == 2` ends a line inside a handler. It used to be printed after the top-level
    // `event Ping: int;` with no line break, commenting out `event Success;`.
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata/Feature1SMLevelDecls/Correct/BugRepro1/FunctionParMutated.p");
    let output = format_checked(&std::fs::read_to_string(file).unwrap());
    assert!(
        output.contains("event Ping: int;\nevent Success;\n"),
        "{output}"
    );
    assert!(
        output.contains("\n      y = Func2(x);  //x == 2\n    }\n"),
        "{output}"
    );
    assert!(output.contains("\n      i = i + 1;  //i: 2\n"), "{output}");
    assert!(
        output.contains("\n  //i: value passed; j: identifies caller"),
        "{output}"
    );
    let program = try_parse(&output).unwrap();
    assert!(
        program
            .decls
            .iter()
            .any(|d| matches!(d, TopDecl::EventDecl(e) if e.name == "Success")),
        "`event Success` must still be declared:\n{output}"
    );
}

#[test]
fn comment_after_top_level_declaration_stays_on_its_line() {
    let input = "\
event eRequest: int;   // client -> server
event eResponse: int;  // server -> client
machine Main { start state S { entry { send this, eRequest, 1; } } } // the only machine
";
    let expected = "\
event eRequest: int;  // client -> server
event eResponse: int;  // server -> client

machine Main {
  start state S {
    entry {
      send this, eRequest, 1;
    }
  }
}  // the only machine
";
    assert_eq!(format_checked(input), expected);
}

#[test]
fn comment_before_closing_brace_stays_in_its_block() {
    let input = "\
event E;
machine M {
  var x: int;
  start state S {
    entry {
      x = 1;
      // last in entry
    }
    on E do {
      // only comment
    }
    // last in state
  }
  fun F() {
    x = 2; // trailing
    // last in fun
  }
  // last in machine
}
// end of file
";
    let expected = "\
event E;

machine M {
  var x: int;

  start state S {
    entry {
      x = 1;
      // last in entry
    }

    on E do {
      // only comment
    }
    // last in state
  }

  fun F() {
    x = 2;  // trailing
    // last in fun
  }
  // last in machine
}
// end of file
";
    assert_eq!(format_checked(input), expected);
}

#[test]
fn comment_inside_multi_line_statement_moves_before_it() {
    let input = "\
machine M {
  var x: int;
  start state S {
    entry {
      x = Add(1, // first
              2); // after
      if (x > 0 && // positive
          x < 10) { // small
        x = 0;
      }
    }
  }
  fun Add(a: int, b: int): int { return a + b; }
}
";
    let expected = "\
machine M {
  var x: int;

  start state S {
    entry {
      // first
      x = Add(1,
              2);  // after
      // positive
      if (x > 0 &&
          x < 10) {  // small
        x = 0;
      }
    }
  }

  fun Add(a: int, b: int): int {
    return a + b;
  }
}
";
    assert_eq!(format_checked(input), expected);
}

#[test]
fn comment_before_brace_or_else_stays_on_the_line() {
    let input = "\
machine M {
  var x: int;
  start state S {
    entry { // set x
      if (x == 0) {
        x = 1;
      } // not zero
      else {
        x = 2;
      }
    }
  }
  fun F(): int  // returns one
  {
    return 1;
  }
}
";
    let expected = "\
machine M {
  var x: int;

  start state S {
    entry {  // set x
      if (x == 0) {
        x = 1;
      } else {  // not zero
        x = 2;
      }
    }
  }

  fun F(): int {  // returns one
    return 1;
  }
}
";
    assert_eq!(format_checked(input), expected);
}

#[test]
fn comments_stay_with_regrouped_machine_members() {
    // Members are printed as variables, states, functions; each keeps its own comments, and the
    // blank line before it.
    let input = "\
event E;

machine Main {
  var a: int;

  // Helper that bumps a
  fun bump() {
    // increment the counter
    a = a + 1;
  }

  // The start state
  start state Init {
    entry {
      bump();
    }
  }

  // late var comment
  var b: int;
}
";
    let expected = "\
event E;

machine Main {
  var a: int;

  // late var comment
  var b: int;

  // The start state
  start state Init {
    entry {
      bump();
    }
  }

  // Helper that bumps a
  fun bump() {
    // increment the counter
    a = a + 1;
  }
}
";
    assert_eq!(format_checked(input), expected);
}

#[test]
fn comments_with_cr_and_crlf_line_endings() {
    // A `//` comment ends at `\r` as well as `\n`, as in the lexer. With CR-only line endings,
    // the header comment used to run to the end of the file and the program was printed twice.
    let lf = "\
// header comment
event A;

machine Main {
  start state S {
    entry {
      raise A; // go
    }

    on A do { }
  }
}
";
    let expected = "\
// header comment
event A;

machine Main {
  start state S {
    entry {
      raise A;  // go
    }

    on A do { }
  }
}
";
    assert_eq!(format_checked(lf), expected);
    assert_eq!(format_checked(&lf.replace('\n', "\r")), expected);
    assert_eq!(format_checked(&lf.replace('\n', "\r\n")), expected);
}

#[test]
fn comment_markers_in_strings_and_non_ascii_text() {
    // `/* y` is inside a string literal, not a comment; `é` used to make the scanner panic on a
    // char boundary.
    let input = "machine Main {\n  start state S {\n    entry {\n      print // c\r\"x\n/* y\";\n    }\n  }\n}\n// fin é";
    let expected = "machine Main {\n  start state S {\n    entry {\n      // c\n      print \"x\n/* y\";\n    }\n  }\n}\n// fin é\n";
    assert_eq!(format_checked(input), expected);

    // A source the lexer rejects is scanned on its own; an unclosed block comment runs to the
    // end of the text.
    let program = try_parse("event A;").unwrap();
    let output =
        party::compiler::formatter::format_program_with_source(&program, "event A; /* é").unwrap();
    assert_eq!(output, "event A;  /* é\n");
}

#[test]
fn format_expr_prints_one_expression() {
    let source = "machine M { var s: seq[int]; var t: (a: int, b: bool); \
        start state S { entry { assert (sizeof(s)  >  0 && t.a==1) || !t.b, \"t is wrong\"; } } }";
    let program = try_parse(source).unwrap();
    let TopDecl::MachineDecl(machine) = &program.decls[0] else {
        panic!("expected a machine")
    };
    let StateBodyItem::Entry(entry) = &machine.body.states[0].items[0] else {
        panic!("expected an entry handler")
    };
    let body = &entry.anon_handler.as_ref().unwrap().body;
    let Stmt::Assert { expr, message, .. } = &body.stmts[0] else {
        panic!("expected an assert")
    };
    assert_eq!(format_expr(expr), "(sizeof(s) > 0 && t.a == 1) || !t.b");
    assert_eq!(format_expr(message.as_ref().unwrap()), "\"t is wrong\"");
}

#[test]
fn format_keeps_the_interface_a_foreign_function_creates() {
    let output = format_checked("fun CreateNode(id: int): machine creates Node;\n");
    assert_eq!(output, "fun CreateNode(id: int): machine creates Node;\n");
}

#[test]
fn format_refuses_pverifier_syntax_it_cannot_print() {
    for source in [
        "pure inc(x: int): int = x + 1;",
        "invariant always: true;",
        "fun Ext(n: int): int return (r: int) requires n > 0 ensures r > n;",
        "machine Main { start state S { entry { var xs: seq[int]; var x: int; \
         foreach (x in xs) invariant x >= 0; { } } } }",
    ] {
        let program = try_parse(source).unwrap();
        let result = party::compiler::formatter::format_program_with_source(&program, source);
        assert!(
            result.is_err(),
            "formatting {source:?} would lose its PVerifier syntax: {result:?}"
        );
    }
}
