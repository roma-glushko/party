//! Effect analysis: what code can do through the functions it calls.
//!
//! P restricts two kinds of code. Exit and `with` handlers run in the middle
//! of a transition, so they must not raise events or change state. Spec
//! monitors only observe, so they must not send, announce, create machines,
//! receive or make nondeterministic choices. The type checker reports such
//! statements where they are written; this module finds the ones reached
//! through calls.

use std::collections::{HashMap, HashSet};

use super::ast::*;
use super::token::Span;

/// What running some code can do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Effects {
    raise: bool,
    change_state: bool,
    /// Sends or announces an event.
    send: bool,
    create: bool,
    receive: bool,
    nondet: bool,
}

impl Effects {
    fn union(self, other: Effects) -> Effects {
        Effects {
            raise: self.raise || other.raise,
            change_state: self.change_state || other.change_state,
            send: self.send || other.send,
            create: self.create || other.create,
            receive: self.receive || other.receive,
            nondet: self.nondet || other.nondet,
        }
    }

    /// What code running mid-transition must not do but this code can.
    fn breaking_transition(self) -> Option<String> {
        describe(&[
            (self.raise, "raise events"),
            (self.change_state, "change state"),
        ])
    }

    /// What a spec monitor must not do but this code can.
    fn breaking_spec(self) -> Option<String> {
        describe(&[
            (self.send, "send or announce events"),
            (self.create, "create machines"),
            (self.receive, "receive events"),
            (self.nondet, "make nondeterministic choices"),
        ])
    }
}

fn describe(effects: &[(bool, &str)]) -> Option<String> {
    let found: Vec<&str> = effects
        .iter()
        .filter(|(has, _)| *has)
        .map(|(_, what)| *what)
        .collect();
    (!found.is_empty()).then(|| found.join(" and "))
}

/// The effects of a body's own statements, and the calls it makes.
#[derive(Default)]
struct Body<'a> {
    own: Effects,
    calls: Vec<(&'a str, Span)>,
}

impl<'a> Body<'a> {
    fn of(body: &'a FunctionBody) -> Self {
        let mut b = Body::default();
        b.stmts(&body.stmts);
        b
    }

    fn stmts(&mut self, stmts: &'a [Stmt]) {
        for s in stmts {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::Compound(stmts, _) => self.stmts(stmts),
            Stmt::Assert { expr, message, .. } | Stmt::Assume { expr, message, .. } => {
                self.expr(expr);
                self.exprs(message.iter());
            }
            Stmt::Print { message, .. } => self.expr(message),
            Stmt::Return { value, .. } => self.exprs(value.iter()),
            Stmt::Break(_) | Stmt::Continue(_) | Stmt::NoStmt(_) => {}
            Stmt::Assign {
                lvalue,
                rvalue: value,
                ..
            }
            | Stmt::AddToSet { lvalue, value, .. }
            | Stmt::Remove {
                lvalue, key: value, ..
            } => {
                self.lvalue(lvalue);
                self.expr(value);
            }
            Stmt::Insert {
                lvalue,
                index,
                value,
                ..
            } => {
                self.lvalue(lvalue);
                self.expr(index);
                self.expr(value);
            }
            Stmt::While { cond, body, .. } => {
                self.expr(cond);
                self.stmt(body);
            }
            Stmt::Foreach {
                collection, body, ..
            } => {
                self.expr(collection);
                self.stmt(body);
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                self.expr(cond);
                self.stmt(then_branch);
                if let Some(e) = else_branch {
                    self.stmt(e);
                }
            }
            Stmt::CtorStmt { args, .. } => {
                self.own.create = true;
                self.exprs(args.iter());
            }
            Stmt::FunCall { name, args, span } => {
                self.calls.push((name, *span));
                self.exprs(args.iter());
            }
            Stmt::Raise { event, args, .. } => {
                self.own.raise = true;
                self.expr(event);
                self.exprs(args.iter());
            }
            Stmt::Send {
                target,
                event,
                args,
                ..
            } => {
                self.own.send = true;
                self.expr(target);
                self.expr(event);
                self.exprs(args.iter());
            }
            Stmt::Announce { event, args, .. } => {
                self.own.send = true;
                self.expr(event);
                self.exprs(args.iter());
            }
            Stmt::Goto { payload, .. } => {
                self.own.change_state = true;
                self.exprs(payload.iter());
            }
            // What a case handler does, the receiving code does.
            Stmt::Receive { cases, .. } => {
                self.own.receive = true;
                for case in cases {
                    self.stmts(&case.handler.body.stmts);
                }
            }
        }
    }

    fn lvalue(&mut self, lvalue: &'a LValue) {
        match lvalue {
            LValue::Var(..) => {}
            LValue::NamedTupleField(base, ..) | LValue::TupleField(base, ..) => self.lvalue(base),
            LValue::Index(base, index, _) => {
                self.lvalue(base);
                self.expr(index);
            }
        }
    }

    fn exprs(&mut self, exprs: impl Iterator<Item = &'a Expr>) {
        for e in exprs {
            self.expr(e);
        }
    }

    fn expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Nondet(_) | Expr::FairNondet(_) => self.own.nondet = true,
            Expr::Choose(bound, _) => {
                self.own.nondet = true;
                self.exprs(bound.iter().map(|b| b.as_ref()));
            }
            Expr::New(_, args, _) => {
                self.own.create = true;
                self.exprs(args.iter());
            }
            Expr::FunCall(name, args, span) => {
                self.calls.push((name, *span));
                self.exprs(args.iter());
            }
            Expr::UnnamedTuple(items, _) | Expr::FormatString(_, items, _) => {
                self.exprs(items.iter())
            }
            Expr::NamedTuple(fields, _) => self.exprs(fields.iter().map(|(_, e)| e)),
            Expr::NamedTupleAccess(e, ..)
            | Expr::TupleAccess(e, ..)
            | Expr::Keys(e, _)
            | Expr::Values(e, _)
            | Expr::Sizeof(e, _)
            | Expr::Neg(e, _)
            | Expr::Not(e, _)
            | Expr::Cast(e, ..)
            | Expr::Paren(e, _) => self.expr(e),
            Expr::SeqMapAccess(l, r, _) | Expr::BinOp(_, l, r, _) => {
                self.expr(l);
                self.expr(r);
            }
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StringLit(..)
            | Expr::NullLit(_)
            | Expr::This(_)
            | Expr::HaltEvent(_)
            | Expr::Iden(..)
            | Expr::Default(..) => {}
        }
    }
}

/// A function: the machine that declares it (`None` for a global function)
/// and its name.
type FunKey<'a> = (Option<&'a str>, &'a str);

struct Analysis<'a> {
    machine_funs: HashMap<&'a str, HashSet<&'a str>>,
    global_funs: HashSet<&'a str>,
    /// What each function can do, through every call it can make.
    effects: HashMap<FunKey<'a>, Effects>,
}

impl<'a> Analysis<'a> {
    fn new(machines: &[&'a MachineDecl], globals: &[&'a FunDecl]) -> Self {
        let mut analysis = Analysis {
            machine_funs: machines
                .iter()
                .map(|m| {
                    (
                        m.name.as_str(),
                        m.body.funs.iter().map(|f| f.name.as_str()).collect(),
                    )
                })
                .collect(),
            global_funs: globals.iter().map(|f| f.name.as_str()).collect(),
            effects: HashMap::new(),
        };

        let mut bodies: Vec<(FunKey, Body)> = Vec::new();
        for m in machines {
            for f in &m.body.funs {
                bodies.extend(
                    f.body
                        .as_ref()
                        .map(|b| ((Some(m.name.as_str()), f.name.as_str()), Body::of(b))),
                );
            }
        }
        for f in globals {
            bodies.extend(
                f.body
                    .as_ref()
                    .map(|b| ((None, f.name.as_str()), Body::of(b))),
            );
        }
        analysis.effects = bodies.iter().map(|(key, body)| (*key, body.own)).collect();

        // Grow every function's effects by its callees' until nothing changes,
        // which also ends on recursive calls.
        let mut changed = true;
        while changed {
            changed = false;
            for (key, body) in &bodies {
                let reached = body
                    .calls
                    .iter()
                    .filter_map(|(callee, _)| analysis.effects_of(key.0, callee))
                    .fold(analysis.effects[key], Effects::union);
                if reached != analysis.effects[key] {
                    analysis.effects.insert(*key, reached);
                    changed = true;
                }
            }
        }
        analysis
    }

    /// The function a call to `name` inside `machine` reaches: the machine's
    /// own function of that name, else the global one.
    fn resolve(&self, machine: Option<&'a str>, name: &'a str) -> Option<FunKey<'a>> {
        let own = machine.filter(|m| {
            self.machine_funs
                .get(m)
                .is_some_and(|funs| funs.contains(name))
        });
        if own.is_some() {
            return Some((own, name));
        }
        self.global_funs.contains(name).then_some((None, name))
    }

    /// Foreign functions have no body to analyze, so they have no effects.
    fn effects_of(&self, machine: Option<&'a str>, name: &'a str) -> Option<Effects> {
        self.effects.get(&self.resolve(machine, name)?).copied()
    }
}

/// Code that reaches, through calls, something its context forbids: each
/// violation's message and where to report it.
pub fn violations(programs: &[Program]) -> Vec<(String, Span)> {
    let mut machines = Vec::new();
    let mut globals = Vec::new();
    for decl in programs.iter().flat_map(|p| &p.decls) {
        match decl {
            TopDecl::MachineDecl(m) | TopDecl::SpecMachineDecl(m) => machines.push(m),
            TopDecl::FunDecl(f) => globals.push(f),
            _ => {}
        }
    }
    let analysis = Analysis::new(&machines, &globals);

    let mut found = Vec::new();
    for m in machines {
        transition_violations(&analysis, m, &mut found);
        if m.is_spec {
            spec_violations(&analysis, m, &mut found);
        }
    }
    found
}

fn transition_violations<'a>(
    analysis: &Analysis<'a>,
    m: &'a MachineDecl,
    found: &mut Vec<(String, Span)>,
) {
    let machine = Some(m.name.as_str());
    for state in &m.body.states {
        for item in &state.items {
            let (role, handler, function, span) = match item {
                StateBodyItem::Exit(e) => ("exit handler", &e.anon_handler, &e.fun_name, e.span),
                StateBodyItem::OnEventGotoState(on) => (
                    "transition handler",
                    &on.with_anon_handler,
                    &on.with_fun_name,
                    on.span,
                ),
                _ => continue,
            };
            let place = format!("state '{}' of machine '{}'", state.name, m.name);
            if let Some(handler) = handler {
                for (callee, call) in Body::of(&handler.body).calls {
                    let breaking = analysis
                        .effects_of(machine, callee)
                        .and_then(Effects::breaking_transition);
                    if let Some(what) = breaking {
                        found.push((
                            format!(
                                "the {role} of {place} cannot call '{callee}', which can {what}"
                            ),
                            call,
                        ));
                    }
                }
            }
            if let Some(name) = function {
                let breaking = analysis
                    .effects_of(machine, name)
                    .and_then(Effects::breaking_transition);
                if let Some(what) = breaking {
                    found.push((
                        format!("function '{name}' is the {role} of {place}, so it cannot {what}"),
                        span,
                    ));
                }
            }
        }
    }
}

/// The monitor's own functions and handlers are checked statement by
/// statement, so only its calls to global functions are left to check.
fn spec_violations<'a>(
    analysis: &Analysis<'a>,
    m: &'a MachineDecl,
    found: &mut Vec<(String, Span)>,
) {
    let machine = Some(m.name.as_str());
    let funs = m.body.funs.iter().filter_map(|f| f.body.as_ref());
    let handlers = m
        .body
        .states
        .iter()
        .flat_map(|s| &s.items)
        .filter_map(|item| match item {
            StateBodyItem::Entry(e) | StateBodyItem::Exit(e) => e.anon_handler.as_ref(),
            StateBodyItem::OnEventDoAction(on) => on.anon_handler.as_ref(),
            StateBodyItem::OnEventGotoState(on) => on.with_anon_handler.as_ref(),
            StateBodyItem::Defer(..) | StateBodyItem::Ignore(..) => None,
        });
    for body in funs.chain(handlers.map(|h| &h.body)) {
        for (callee, call) in Body::of(body).calls {
            if analysis
                .resolve(machine, callee)
                .is_some_and(|(owner, _)| owner.is_some())
            {
                continue;
            }
            let breaking = analysis
                .effects_of(machine, callee)
                .and_then(Effects::breaking_spec);
            if let Some(what) = breaking {
                found.push((
                    format!(
                        "spec machine '{}' cannot call '{callee}', which can {what}",
                        m.name
                    ),
                    call,
                ));
            }
        }
    }
}
