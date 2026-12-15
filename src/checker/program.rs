//! Declarations of a program, indexed by name for the runtime.

use std::collections::HashMap;

use indexmap::IndexMap;

use crate::compiler::ast::*;

/// Every declaration the runtime looks up, built once per check and shared by
/// all iterations.
#[derive(Debug, Default)]
pub struct ProgramIndex {
    /// Machines and spec monitors, in declaration order.
    pub machines: IndexMap<String, MachineDecl>,
    pub events: HashMap<String, Option<PType>>,
    /// Enum name -> element names in declaration order.
    pub enums: HashMap<String, Vec<String>>,
    /// Enum element -> enum name.
    pub enum_elements: HashMap<String, String>,
    /// Enum element -> its integer value.
    pub enum_values: HashMap<String, i64>,
    pub typedefs: HashMap<String, PType>,
    pub global_funs: HashMap<String, FunDecl>,
    /// Global parameters (`param g: int;`) in declaration order.
    pub global_params: Vec<(String, PType)>,
    pub modules: HashMap<String, ModExpr>,
    /// Event set name -> its events.
    pub event_sets: HashMap<String, Vec<String>>,
    /// Test declarations in declaration order.
    pub tests: Vec<TestDecl>,
    /// Implementation declarations in declaration order.
    pub implementations: Vec<ImplementationDecl>,
}

impl ProgramIndex {
    pub fn new(programs: &[Program]) -> Self {
        let mut index = Self::default();
        for decl in programs.iter().flat_map(|p| &p.decls) {
            match decl {
                TopDecl::EventDecl(e) => {
                    index.events.insert(e.name.clone(), e.payload.clone());
                }
                TopDecl::EnumTypeDef(e) => {
                    for (i, el) in e.elements.iter().enumerate() {
                        index.enum_elements.insert(el.name.clone(), e.name.clone());
                        index
                            .enum_values
                            .insert(el.name.clone(), el.value.unwrap_or(i as i64));
                    }
                    let names = e.elements.iter().map(|el| el.name.clone()).collect();
                    index.enums.insert(e.name.clone(), names);
                }
                TopDecl::TypeDef(td) => {
                    if let Some(ty) = &td.ty {
                        index.typedefs.insert(td.name.clone(), ty.clone());
                    }
                }
                TopDecl::MachineDecl(m) | TopDecl::SpecMachineDecl(m) => {
                    index.machines.insert(m.name.clone(), m.clone());
                }
                TopDecl::FunDecl(f) => {
                    index.global_funs.insert(f.name.clone(), f.clone());
                }
                TopDecl::ModuleDecl(m) => {
                    index.modules.insert(m.name.clone(), m.expr.clone());
                }
                TopDecl::GlobalParamDecl(gp) => {
                    for name in &gp.names {
                        index.global_params.push((name.clone(), gp.ty.clone()));
                    }
                }
                TopDecl::EventSetDecl(es) => {
                    index.event_sets.insert(es.name.clone(), es.events.clone());
                }
                TopDecl::TestDecl(t) => index.tests.push(t.clone()),
                TopDecl::ImplementationDecl(i) => index.implementations.push(i.clone()),
                // Interfaces only name machines; modules bind them.
                TopDecl::InterfaceDecl(_) => {}
            }
        }
        index
    }

    pub fn machine(&self, name: &str) -> Option<&MachineDecl> {
        self.machines.get(name)
    }

    /// Spec monitors, in declaration order.
    pub fn spec_names(&self) -> Vec<String> {
        self.machines
            .values()
            .filter(|m| m.is_spec)
            .map(|m| m.name.clone())
            .collect()
    }
}
