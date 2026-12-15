//! Test cases: which main machine, monitors, interface bindings and global
//! parameter values one model-checking run uses.

use std::collections::{BTreeSet, HashMap};

use crate::compiler::ast::*;

use super::program::ProgramIndex;
use super::value::PValue;

#[derive(Debug, Clone, PartialEq)]
pub struct TestCase {
    /// Test name; parametric instances are named like upstream P
    /// (`Test___g1_1__g2_neg3`).
    pub name: String,
    /// Name of the test declaration the case comes from.
    pub declaration: String,
    pub main: String,
    /// The machines of the test's module, main included, in declaration order.
    pub machines: Vec<String>,
    /// Spec monitors attached to the run, in declaration order.
    pub monitors: Vec<String>,
    /// Interface name -> implementing machine.
    pub bindings: HashMap<String, String>,
    /// Values of the global parameters this instance assigns.
    pub params: Vec<(String, PValue)>,
}

impl TestCase {
    /// The run used when a program declares no tests: machine `Main` with
    /// every spec monitor attached.
    ///
    /// Upstream P attaches no monitors to its default test. Party attaches all
    /// of them so that programs without test declarations still check their
    /// specs.
    pub fn default_for(index: &ProgramIndex) -> Option<TestCase> {
        index.machine("Main").filter(|m| !m.is_spec)?;
        Some(TestCase {
            name: "Main".to_string(),
            declaration: "Main".to_string(),
            main: "Main".to_string(),
            machines: index
                .machines
                .values()
                .filter(|m| !m.is_spec)
                .map(|m| m.name.clone())
                .collect(),
            monitors: index.spec_names(),
            bindings: HashMap::new(),
            params: Vec::new(),
        })
    }
}

/// All test cases of a program: one per test declaration (parametric tests
/// expanded into their instances) and one per implementation declaration, as
/// upstream P checks both. With neither, the default test (see
/// `TestCase::default_for`).
pub fn discover(index: &ProgramIndex) -> Result<Vec<TestCase>, String> {
    let mut cases = Vec::new();
    for test in &index.tests {
        cases.extend(expand(index, test)?);
    }
    for implementation in &index.implementations {
        cases.push(module_case(
            index,
            &format!("implementation '{}'", implementation.name),
            &implementation.name,
            implementation.main_machine.as_ref(),
            &implementation.module_expr,
        )?);
    }
    if !cases.is_empty() {
        return Ok(cases);
    }
    TestCase::default_for(index).map(|t| vec![t]).ok_or_else(|| {
        "nothing to check: the program declares no tests, no implementations and no machine named 'Main'"
            .to_string()
    })
}

fn expand(index: &ProgramIndex, test: &TestDecl) -> Result<Vec<TestCase>, String> {
    let template = module_case(
        index,
        &format!("test '{}'", test.name),
        &test.name,
        test.main_machine.as_ref(),
        &test.module_expr,
    )?;
    let Some(ranges) = &test.params else {
        return Ok(vec![template]);
    };

    let assignments = parametric_assignments(
        ranges,
        test.assume_expr.as_ref(),
        test.coverage.map_or(ranges.len(), |c| c.t() as usize),
    )
    .map_err(|e| format!("test '{}': {e}", test.name))?;
    Ok(assignments
        .into_iter()
        .map(|values| {
            let mut case = template.clone();
            case.name = instance_name(&test.name, ranges, &values);
            case.params = ranges
                .iter()
                .zip(values)
                .map(|(r, v)| (r.name.clone(), param_value(v)))
                .collect();
            case
        })
        .collect())
}

/// The case of a test or implementation declaration (`what` names it in
/// errors): its main machine, the monitors it asserts and the interface
/// bindings of its module.
fn module_case(
    index: &ProgramIndex,
    what: &str,
    name: &str,
    main_machine: Option<&String>,
    module: &ModExpr,
) -> Result<TestCase, String> {
    let main = main_machine
        .cloned()
        .or_else(|| main_of(module))
        .ok_or_else(|| format!("{what} does not name its main machine"))?;
    if index.machine(&main).is_none_or(|m| m.is_spec) {
        return Err(format!("{what}: main machine '{main}' is not declared"));
    }

    let mut info = ModuleInfo::default();
    info.collect(index, module);
    info.machines.insert(main.clone());
    // Declaration order keeps monitor creation, and so observation order, stable.
    let in_declaration_order = |names: &BTreeSet<String>, specs: bool| {
        index
            .machines
            .values()
            .filter(|m| m.is_spec == specs && names.contains(&m.name))
            .map(|m| m.name.clone())
            .collect()
    };

    Ok(TestCase {
        name: name.to_string(),
        declaration: name.to_string(),
        main,
        machines: in_declaration_order(&info.machines, false),
        monitors: in_declaration_order(&info.asserted, true),
        bindings: info.bindings,
        params: Vec::new(),
    })
}

fn main_of(expr: &ModExpr) -> Option<String> {
    match expr {
        ModExpr::MainMachine(name, _) => Some(name.clone()),
        ModExpr::Paren(inner)
        | ModExpr::HideEvents(_, inner)
        | ModExpr::HideInterfaces(_, inner)
        | ModExpr::AssertMod(_, inner)
        | ModExpr::Rename(_, _, inner) => main_of(inner),
        _ => None,
    }
}

/// What a module expression puts in a test.
#[derive(Default)]
struct ModuleInfo {
    /// Monitors asserted (`assert M in ...`).
    asserted: BTreeSet<String>,
    /// Interface -> implementing machine (`{ Machine -> Interface }`).
    bindings: HashMap<String, String>,
    /// Machines the module contains.
    machines: BTreeSet<String>,
}

impl ModuleInfo {
    fn collect(&mut self, index: &ProgramIndex, expr: &ModExpr) {
        match expr {
            ModExpr::Primitive(binds) => {
                for bind in binds {
                    self.machines.insert(bind.machine.clone());
                    if let Some(interface) = &bind.interface {
                        self.bindings
                            .insert(interface.clone(), bind.machine.clone());
                    }
                }
            }
            ModExpr::Named(name) => {
                if let Some(inner) = index.modules.get(name) {
                    self.collect(index, inner);
                }
            }
            ModExpr::AssertMod(monitors, inner) => {
                self.asserted.extend(monitors.iter().cloned());
                self.collect(index, inner);
            }
            ModExpr::Paren(inner)
            | ModExpr::HideEvents(_, inner)
            | ModExpr::HideInterfaces(_, inner)
            | ModExpr::Rename(_, _, inner)
            | ModExpr::MainMachine(_, inner) => self.collect(index, inner),
            ModExpr::Compose(exprs) | ModExpr::Union(exprs) => {
                for e in exprs {
                    self.collect(index, e);
                }
            }
        }
    }
}

fn param_value(v: ParamValue) -> PValue {
    match v {
        ParamValue::Int(i) => PValue::Int(i),
        ParamValue::Bool(b) => PValue::Bool(b),
    }
}

/// `Name___p1_v1__p2_v2`, with negative numbers spelled `neg5` (upstream P's
/// naming, so instance names match between the two tools).
pub fn instance_name(test: &str, ranges: &[ParamRange], values: &[ParamValue]) -> String {
    let parts: Vec<String> = ranges
        .iter()
        .zip(values)
        .map(|(r, v)| {
            let value = match v {
                ParamValue::Int(i) if *i < 0 => format!("neg{}", i.unsigned_abs()),
                other => other.to_string(),
            };
            format!("{}_{value}", r.name)
        })
        .collect();
    if parts.is_empty() {
        test.to_string()
    } else {
        format!("{test}___{}", parts.join("__"))
    }
}

/// The parameter assignments a parametric test runs, following upstream P:
/// the cartesian product of the ranges (first parameter varying fastest),
/// filtered by `assume`, then reduced greedily to cover every combination of
/// `t` parameter values (t-wise coverage) when `t` is below the parameter count.
pub fn parametric_assignments(
    ranges: &[ParamRange],
    assume: Option<&Expr>,
    t: usize,
) -> Result<Vec<Vec<ParamValue>>, String> {
    let n = ranges.len();
    if t < 1 || t > n {
        return Err(format!("t-wise coverage {t} must be between 1 and {n}"));
    }
    if ranges.iter().any(|r| r.values.is_empty()) {
        return Ok(Vec::new());
    }

    let mut assignments: Vec<Vec<usize>> = Vec::new();
    let mut indices = vec![0usize; n];
    loop {
        let values: Vec<ParamValue> = indices
            .iter()
            .zip(ranges)
            .map(|(&i, r)| r.values[i])
            .collect();
        let keep = match assume {
            Some(expr) => eval_assume(expr, ranges, &values)?,
            None => true,
        };
        if keep {
            assignments.push(indices.clone());
        }
        if !next_index(&mut indices, ranges) {
            break;
        }
    }

    let chosen: Vec<usize> = if t == n {
        (0..assignments.len()).collect()
    } else {
        greedy_t_wise(ranges, &assignments, t)
    };
    Ok(chosen
        .into_iter()
        .map(|a| {
            assignments[a]
                .iter()
                .zip(ranges)
                .map(|(&i, r)| r.values[i])
                .collect()
        })
        .collect())
}

fn next_index(indices: &mut [usize], ranges: &[ParamRange]) -> bool {
    for (i, range) in indices.iter_mut().zip(ranges) {
        *i += 1;
        if *i < range.values.len() {
            return true;
        }
        *i = 0;
    }
    false
}

/// Picks, until every t-combination of parameter values that some assignment
/// covers is covered, the assignment covering the most uncovered combinations
/// (the earliest one on ties).
fn greedy_t_wise(ranges: &[ParamRange], assignments: &[Vec<usize>], t: usize) -> Vec<usize> {
    // A combination is a list of (parameter, value index) pairs.
    let mut combos: Vec<Vec<(usize, usize)>> = Vec::new();
    for params in subsets(ranges.len(), t) {
        let mut partial: Vec<Vec<(usize, usize)>> = vec![Vec::new()];
        for p in params {
            partial = partial
                .into_iter()
                .flat_map(|c| {
                    (0..ranges[p].values.len()).map(move |v| {
                        let mut c = c.clone();
                        c.push((p, v));
                        c
                    })
                })
                .collect();
        }
        combos.extend(partial);
    }

    let covers = |a: &[usize]| -> BTreeSet<usize> {
        combos
            .iter()
            .enumerate()
            .filter(|(_, c)| c.iter().all(|&(p, v)| a[p] == v))
            .map(|(i, _)| i)
            .collect()
    };
    let mut remaining: Vec<(usize, BTreeSet<usize>)> = assignments
        .iter()
        .enumerate()
        .map(|(i, a)| (i, covers(a)))
        .collect();
    let mut uncovered: BTreeSet<usize> = remaining.iter().flat_map(|(_, c)| c.clone()).collect();

    let mut chosen = Vec::new();
    while !uncovered.is_empty() {
        let mut best = 0;
        let mut best_count = 0;
        for (pos, (_, cover)) in remaining.iter().enumerate() {
            let count = cover.intersection(&uncovered).count();
            if count > best_count {
                best = pos;
                best_count = count;
            }
        }
        let (assignment, cover) = remaining.remove(best);
        uncovered.retain(|c| !cover.contains(c));
        chosen.push(assignment);
    }
    chosen
}

/// All k-element subsets of 0..n, as ascending index lists.
fn subsets(n: usize, k: usize) -> Vec<Vec<usize>> {
    if k == 0 {
        return vec![Vec::new()];
    }
    (0..n)
        .flat_map(|first| {
            subsets(n - first - 1, k - 1).into_iter().map(move |rest| {
                let mut s = vec![first];
                s.extend(rest.into_iter().map(|i| i + first + 1));
                s
            })
        })
        .collect()
}

/// Evaluates an `assume` condition over literal parameter values.
fn eval_assume(expr: &Expr, ranges: &[ParamRange], values: &[ParamValue]) -> Result<bool, String> {
    match eval_param_expr(expr, ranges, values)? {
        ParamValue::Bool(b) => Ok(b),
        ParamValue::Int(_) => Err("assume condition must be a boolean".to_string()),
    }
}

fn eval_param_expr(
    expr: &Expr,
    ranges: &[ParamRange],
    values: &[ParamValue],
) -> Result<ParamValue, String> {
    use ParamValue::{Bool, Int};
    let eval = |e: &Expr| eval_param_expr(e, ranges, values);
    let unsupported = || {
        "assume may only use parameters, literals and arithmetic, comparison or logic operators"
            .to_string()
    };
    let overflow = || "integer overflow in assume condition".to_string();
    Ok(match expr {
        Expr::IntLit(v, _) => Int(*v),
        Expr::BoolLit(b, _) => Bool(*b),
        Expr::Paren(inner, _) => eval(inner)?,
        Expr::Iden(name, _) => ranges
            .iter()
            .position(|r| &r.name == name)
            .map(|i| values[i])
            .ok_or_else(|| {
                format!("assume refers to '{name}', which is not a parameter of the test")
            })?,
        Expr::Not(inner, _) => match eval(inner)? {
            Bool(b) => Bool(!b),
            Int(_) => return Err(unsupported()),
        },
        Expr::Neg(inner, _) => match eval(inner)? {
            Int(i) => Int(i.checked_neg().ok_or_else(overflow)?),
            Bool(_) => return Err(unsupported()),
        },
        Expr::BinOp(op, lhs, rhs, _) => {
            let (l, r) = (eval(lhs)?, eval(rhs)?);
            match (op, l, r) {
                (BinOp::Eq, l, r) => Bool(l == r),
                (BinOp::Ne, l, r) => Bool(l != r),
                (BinOp::And, Bool(a), Bool(b)) => Bool(a && b),
                (BinOp::Or, Bool(a), Bool(b)) => Bool(a || b),
                (BinOp::Lt, Int(a), Int(b)) => Bool(a < b),
                (BinOp::Le, Int(a), Int(b)) => Bool(a <= b),
                (BinOp::Gt, Int(a), Int(b)) => Bool(a > b),
                (BinOp::Ge, Int(a), Int(b)) => Bool(a >= b),
                (BinOp::Add, Int(a), Int(b)) => Int(a.checked_add(b).ok_or_else(overflow)?),
                (BinOp::Sub, Int(a), Int(b)) => Int(a.checked_sub(b).ok_or_else(overflow)?),
                (BinOp::Mul, Int(a), Int(b)) => Int(a.checked_mul(b).ok_or_else(overflow)?),
                (BinOp::Div | BinOp::Mod, Int(_), Int(0)) => {
                    return Err("division by zero in assume condition".to_string());
                }
                (BinOp::Div, Int(a), Int(b)) => Int(a.checked_div(b).ok_or_else(overflow)?),
                (BinOp::Mod, Int(a), Int(b)) => Int(a.checked_rem(b).ok_or_else(overflow)?),
                _ => return Err(unsupported()),
            }
        }
        _ => return Err(unsupported()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(name: &str, values: &[ParamValue]) -> ParamRange {
        ParamRange {
            name: name.to_string(),
            values: values.to_vec(),
        }
    }

    #[test]
    fn names_negative_and_bool_values_like_upstream() {
        let ranges = [
            range("g1", &[ParamValue::Int(-5)]),
            range("b", &[ParamValue::Bool(true)]),
        ];
        let name = instance_name("T", &ranges, &[ParamValue::Int(-5), ParamValue::Bool(true)]);
        assert_eq!(name, "T___g1_neg5__b_true");
    }

    #[test]
    fn full_product_varies_first_parameter_fastest() {
        let ranges = [
            range("a", &[ParamValue::Int(1), ParamValue::Int(2)]),
            range("b", &[ParamValue::Bool(true), ParamValue::Bool(false)]),
        ];
        let got = parametric_assignments(&ranges, None, 2).unwrap();
        assert_eq!(
            got,
            vec![
                vec![ParamValue::Int(1), ParamValue::Bool(true)],
                vec![ParamValue::Int(2), ParamValue::Bool(true)],
                vec![ParamValue::Int(1), ParamValue::Bool(false)],
                vec![ParamValue::Int(2), ParamValue::Bool(false)],
            ]
        );
    }

    #[test]
    fn one_wise_coverage_takes_each_value_once() {
        let ints = [ParamValue::Int(1), ParamValue::Int(2), ParamValue::Int(3)];
        let ranges = [range("a", &ints), range("b", &ints)];
        let got = parametric_assignments(&ranges, None, 1).unwrap();
        assert_eq!(got.len(), 3);
    }
}
