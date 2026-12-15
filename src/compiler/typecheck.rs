//! Type checker and static analysis for P programs.
//! Implements all static checks that the P compiler performs.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;

use super::SourceFile;
use super::ast::*;
use super::errors::CompileError;
use super::token::Span;
use super::types::PResolvedType;

/// Run all static analysis on a parsed program: `programs[i]` parsed from
/// `files[i]`, lexed as file `i` so that errors can say where they are.
/// Returns errors if any static checks fail.
pub fn check_program(programs: &[Program], files: &[SourceFile]) -> Result<(), Vec<CompileError>> {
    let mut checker = TypeChecker::new(files);
    checker.check(programs)?;
    Ok(())
}

// ---- Declarations stored in scope ----

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct EventInfo {
    payload: Option<PResolvedType>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct MachineInfo {
    is_spec: bool,
    states: Vec<String>,
    start_state: Option<String>,
    fields: Vec<(String, PResolvedType)>,
    functions: Vec<String>,
    observes: Option<Vec<String>>,
    state_handlers: IndexMap<String, StateHandlerInfo>,
    entry_payload: Option<PResolvedType>,
    span: Span,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct StateHandlerInfo {
    entry: EntryDecl,
    handlers: Vec<(String, HandlerKind)>, // event name -> kind
    deferred: Vec<String>,
    ignored: Vec<String>,
    is_start: bool,
    temperature: Option<Temperature>,
    /// The state's declaration, where errors about its handlers are reported.
    span: Span,
}

#[derive(Debug, Clone)]
enum HandlerKind {
    Do,
    Goto(String),
}

/// What a state's entry takes, kept unresolved until bodies are checked, when
/// typedefs and global functions declared later (or in another file) are known.
#[derive(Debug, Clone)]
enum EntryDecl {
    /// No entry function: the anonymous handler's parameter type, if any.
    Inline(Option<PType>),
    /// An entry naming a function.
    Named(String),
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct FunctionInfo {
    params: Vec<(String, PResolvedType)>,
    ret_type: Option<PResolvedType>,
    is_foreign: bool,
    // Capabilities (populated during purity propagation)
    can_send: bool,
    can_raise: bool,
    can_change_state: bool,
    can_create: bool,
    can_receive: bool,
    is_nondeterministic: bool,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct EnumInfo {
    elements: Vec<String>,
}

/// Declarations are kept in insertion order, which is declaration order, so
/// that errors found by walking them come in the same order on every run.
struct TypeChecker<'a> {
    files: &'a [SourceFile],
    errors: Vec<CompileError>,
    // Global declarations
    events: IndexMap<String, EventInfo>,
    machines: IndexMap<String, MachineInfo>,
    functions: IndexMap<String, FunctionInfo>,
    enums: IndexMap<String, EnumInfo>,
    enum_elements: IndexMap<String, String>, // element -> enum name
    typedefs: IndexMap<String, PResolvedType>,
    interfaces: IndexMap<String, Option<PResolvedType>>,
    event_sets: IndexMap<String, Vec<String>>,
    global_params: IndexMap<String, PResolvedType>,
    /// Global function ASTs for purity analysis.
    global_funs_ast: IndexMap<String, FunDecl>,
    /// Machine method ASTs, keyed `Machine::name`: with `global_funs_ast`,
    /// what a call or a named entry resolves to.
    machine_funs_ast: IndexMap<String, FunDecl>,
    /// Names of machines, spec machines and interfaces, declared before any type
    /// is resolved so that a type can name one declared after it.
    permission_names: HashSet<String>,
    /// Names of event sets and events, which P accepts as types, declared
    /// alongside `permission_names`.
    event_type_names: HashSet<String>,
    /// Type names already reported as undeclared, with where they are written:
    /// a type can be resolved more than once, but is reported once.
    unknown_type_names: HashSet<(String, Span)>,
}

impl<'a> TypeChecker<'a> {
    fn new(files: &'a [SourceFile]) -> Self {
        let mut tc = Self {
            files,
            errors: Vec::new(),
            events: IndexMap::new(),
            machines: IndexMap::new(),
            functions: IndexMap::new(),
            enums: IndexMap::new(),
            enum_elements: IndexMap::new(),
            typedefs: IndexMap::new(),
            interfaces: IndexMap::new(),
            event_sets: IndexMap::new(),
            global_params: IndexMap::new(),
            global_funs_ast: IndexMap::new(),
            machine_funs_ast: IndexMap::new(),
            permission_names: HashSet::new(),
            event_type_names: HashSet::new(),
            unknown_type_names: HashSet::new(),
        };

        // Built-in events
        tc.events
            .insert("null".to_string(), EventInfo { payload: None });
        tc.events
            .insert("halt".to_string(), EventInfo { payload: None });

        tc
    }

    fn err(&mut self, msg: impl Into<String>, span: Span) {
        let error = match self.files.get(span.file) {
            Some(file) => {
                CompileError::from_offset(msg, &file.text, span.start).in_file(&file.path)
            }
            None => CompileError::new(msg),
        };
        self.errors.push(error);
    }

    /// The spec monitor whose code `ctx` is cannot `action`.
    fn err_in_spec(&mut self, ctx: &FnContext, action: &str, span: Span) {
        let machine = ctx.machine.as_deref().unwrap_or_default();
        self.err(format!("spec machine '{machine}' cannot {action}"), span);
    }

    fn check(&mut self, programs: &[Program]) -> Result<(), Vec<CompileError>> {
        // Phase 1: Register all declarations. As in P, a type may name a declaration
        // that comes after it, or is in another file: first every name a type can
        // refer to is declared and every typedef resolved, then the declarations
        // that use types are registered.
        let mut typedefs = IndexMap::new();
        for prog in programs {
            for decl in &prog.decls {
                self.declare_type_name(decl, &mut typedefs);
            }
        }
        self.resolve_typedefs(&typedefs);
        for prog in programs {
            for decl in &prog.decls {
                self.register_decl(decl);
            }
        }
        self.resolve_entry_payloads();

        // Phase 1b: Check for duplicate fields in named tuple types
        for prog in programs {
            for decl in &prog.decls {
                self.check_named_tuple_fields(decl);
            }
        }

        // Phase 3: Validate machines (start states, handlers, spec restrictions)
        let machine_names: Vec<String> = self.machines.keys().cloned().collect();
        for name in &machine_names {
            self.validate_machine(name);
        }

        // Phase 3b: Validate event names in handlers (all events registered by now)
        self.validate_event_handler_names();

        // Phase 4: Type-check function bodies
        for prog in programs {
            for decl in &prog.decls {
                self.check_decl_bodies(decl);
            }
        }

        // Phase 5: Propagate purity and check capability restrictions
        self.propagate_purity(programs);

        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(std::mem::take(&mut self.errors))
        }
    }

    // ---- Phase 1: Register declarations ----

    fn register_decl(&mut self, decl: &TopDecl) {
        match decl {
            TopDecl::EventDecl(e) => {
                if e.name == "null" || e.name == "halt" {
                    self.err(
                        format!("cannot declare reserved event '{}'", e.name),
                        e.span,
                    );
                    return;
                }
                if self.events.contains_key(&e.name) {
                    self.err(format!("duplicate event declaration '{}'", e.name), e.span);
                    return;
                }
                let payload = e.payload.as_ref().map(|t| self.resolve_type_at(t, e.span));
                self.events.insert(e.name.clone(), EventInfo { payload });
            }
            TopDecl::EnumTypeDef(_) | TopDecl::TypeDef(_) => {
                // Declared before everything else: see declare_type_name.
            }
            TopDecl::EventSetDecl(es) => {
                self.event_sets.insert(es.name.clone(), es.events.clone());
            }
            TopDecl::InterfaceDecl(i) => {
                let payload = i.payload.as_ref().map(|t| self.resolve_type_at(t, i.span));
                self.interfaces.insert(i.name.clone(), payload);
            }
            TopDecl::MachineDecl(m) | TopDecl::SpecMachineDecl(m) => {
                self.register_machine(m);
            }
            TopDecl::FunDecl(f) => {
                self.register_function(f, None);
                self.global_funs_ast.insert(f.name.clone(), f.clone());
            }
            TopDecl::TestDecl(t) => {
                // Validate parametric test declarations
                if let Some(params) = &t.params {
                    for param in params {
                        // Check for duplicate values in range
                        let mut seen = HashSet::new();
                        for val in &param.values {
                            if !seen.insert(val) {
                                self.err(
                                    format!(
                                        "duplicate value {} in parameter range for '{}'",
                                        val, param.name
                                    ),
                                    t.span,
                                );
                            }
                        }
                    }
                }
            }
            TopDecl::GlobalParamDecl(gp) => {
                // Register global parameters as known variables
                let ty = self.resolve_type_at(&gp.ty, gp.span);
                for name in &gp.names {
                    self.global_params.insert(name.clone(), ty.clone());
                }
            }
            TopDecl::ModuleDecl(_) | TopDecl::ImplementationDecl(_) => {
                // Handled elsewhere or skipped
            }
        }
    }

    /// Declares what `decl` names if a type can refer to it: an enum (with its
    /// elements), a typedef (resolved later, in `resolve_typedefs`), a machine or
    /// an interface.
    fn declare_type_name<'p>(
        &mut self,
        decl: &'p TopDecl,
        typedefs: &mut IndexMap<String, &'p TypeDefDecl>,
    ) {
        match decl {
            TopDecl::EnumTypeDef(e) => {
                if self.enums.contains_key(&e.name) {
                    self.err(format!("duplicate enum declaration '{}'", e.name), e.span);
                    return;
                }
                let elements: Vec<String> = e.elements.iter().map(|el| el.name.clone()).collect();
                for el in &elements {
                    if self.enum_elements.contains_key(el) {
                        self.err(format!("duplicate enum element '{el}'"), e.span);
                    }
                    self.enum_elements.insert(el.clone(), e.name.clone());
                }
                self.enums.insert(e.name.clone(), EnumInfo { elements });
            }
            TopDecl::TypeDef(td) => {
                if td.name.starts_with('_') {
                    return; // Skip PVerifier placeholder decls
                }
                typedefs.insert(td.name.clone(), td);
            }
            TopDecl::MachineDecl(m) | TopDecl::SpecMachineDecl(m) => {
                self.permission_names.insert(m.name.clone());
            }
            TopDecl::InterfaceDecl(i) => {
                self.permission_names.insert(i.name.clone());
            }
            TopDecl::EventSetDecl(es) => {
                self.event_type_names.insert(es.name.clone());
            }
            TopDecl::EventDecl(e) => {
                self.event_type_names.insert(e.name.clone());
            }
            _ => {}
        }
    }

    /// Resolves every typedef, each after the typedefs it names, as P resolves a
    /// typedef where it is first named. A typedef that names itself, directly or
    /// through others, is an error, as in P.
    fn resolve_typedefs(&mut self, decls: &IndexMap<String, &TypeDefDecl>) {
        let mut in_progress = Vec::new();
        for name in decls.keys() {
            self.resolve_typedef(name, decls, &mut in_progress);
        }
        // Only now is every typedef known, those in a cycle included.
        for td in decls.values() {
            if let Some(ty) = &td.ty {
                self.report_unknown_type_names(ty, td.span);
            }
        }
    }

    fn resolve_typedef(
        &mut self,
        name: &str,
        decls: &IndexMap<String, &TypeDefDecl>,
        in_progress: &mut Vec<String>,
    ) {
        if self.typedefs.contains_key(name) {
            return;
        }
        let td = decls[name];
        let Some(ty) = &td.ty else {
            self.typedefs
                .insert(name.to_string(), PResolvedType::Foreign(name.to_string()));
            return;
        };
        in_progress.push(name.to_string());
        let mut names = Vec::new();
        named_types(ty, &mut names);
        for named in names {
            if in_progress.contains(&named) {
                self.err(
                    format!("circular type definition involving '{named}'"),
                    td.span,
                );
            } else if decls.contains_key(&named) {
                self.resolve_typedef(&named, decls, in_progress);
            }
        }
        in_progress.pop();
        let resolved = self.resolve_type(ty);
        self.typedefs.insert(name.to_string(), resolved);
    }

    /// What `new M(…)` passes is what the entry of M's start state takes. The
    /// entry may name a function declared after the machine, so this is worked
    /// out once every declaration is registered.
    fn resolve_entry_payloads(&mut self) {
        let names: Vec<String> = self.machines.keys().cloned().collect();
        for name in names {
            let machine = &self.machines[&name];
            let payload = machine
                .start_state
                .as_ref()
                .and_then(|start| machine.state_handlers.get(start))
                .and_then(|state| self.entry_param_types(&name, &state.entry))
                .and_then(|params| params.into_iter().next());
            self.machines[&name].entry_payload = payload.clone();
            self.interfaces.insert(name, payload);
        }
    }

    fn register_machine(&mut self, m: &MachineDecl) {
        if self.machines.contains_key(&m.name) {
            self.err(
                format!("duplicate machine declaration '{}'", m.name),
                m.span,
            );
            return;
        }

        let mut info = MachineInfo {
            is_spec: m.is_spec,
            states: Vec::new(),
            start_state: None,
            fields: Vec::new(),
            functions: Vec::new(),
            observes: m.observes.clone(),
            state_handlers: IndexMap::new(),
            entry_payload: None,
            span: m.span,
        };

        // Register fields
        for var in &m.body.vars {
            let ty = self.resolve_type_at(&var.ty, var.span);
            for name in &var.names {
                info.fields.push((name.clone(), ty.clone()));
            }
        }

        // Register states
        for state in &m.body.states {
            if info.states.contains(&state.name) {
                self.err(
                    format!("duplicate state '{}' in machine '{}'", state.name, m.name),
                    state.span,
                );
                continue;
            }
            info.states.push(state.name.clone());

            if state.is_start {
                if info.start_state.is_some() {
                    self.err(
                        format!("multiple start states in machine '{}'", m.name),
                        state.span,
                    );
                } else {
                    info.start_state = Some(state.name.clone());
                }
            }

            // State handler info built after functions (see below)
        }

        // Register functions BEFORE building state handlers
        // (entry handlers may reference named functions)
        for fun in &m.body.funs {
            let qualified = format!("{}::{}", m.name, fun.name);
            info.functions.push(fun.name.clone());
            self.register_function(fun, Some(&m.name));
            let finfo = self.functions.get(&fun.name).cloned();
            if let Some(fi) = finfo {
                self.functions.insert(qualified.clone(), fi);
            }
            self.machine_funs_ast.insert(qualified, fun.clone());
        }

        // Now build state handler info (after functions are registered)
        for state in &m.body.states {
            let handler_info = self.build_state_handler_info(state, &m.name);
            info.state_handlers.insert(state.name.clone(), handler_info);
        }

        // Also register as an interface; its payload is set by resolve_entry_payloads.
        self.interfaces.insert(m.name.clone(), None);

        self.machines.insert(m.name.clone(), info);
    }

    fn build_state_handler_info(&mut self, state: &StateDecl, machine: &str) -> StateHandlerInfo {
        let mut info = StateHandlerInfo {
            entry: EntryDecl::Inline(None),
            handlers: Vec::new(),
            deferred: Vec::new(),
            ignored: Vec::new(),
            is_start: state.is_start,
            temperature: state.temperature,
            span: state.span,
        };

        for item in &state.items {
            match item {
                StateBodyItem::Entry(ee) => {
                    if let Some(handler) = &ee.anon_handler {
                        info.entry =
                            EntryDecl::Inline(handler.param.as_ref().map(|p| p.ty.clone()));
                    }
                    if let Some(fun_name) = &ee.fun_name {
                        info.entry = EntryDecl::Named(fun_name.clone());
                    }
                }
                StateBodyItem::Exit(_) => {}
                StateBodyItem::Defer(events, span) => {
                    for event in events {
                        if event == "null" {
                            self.err("cannot defer the null event", *span);
                        }
                        info.deferred.push(event.clone());
                    }
                }
                StateBodyItem::Ignore(events, span) => {
                    for event in events {
                        if event == "null" {
                            self.err("cannot ignore the null event", *span);
                        }
                        info.ignored.push(event.clone());
                    }
                }
                StateBodyItem::OnEventDoAction(on) => {
                    for event in &on.events {
                        info.handlers.push((event.clone(), HandlerKind::Do));
                    }
                }
                StateBodyItem::OnEventGotoState(on) => {
                    for event in &on.events {
                        info.handlers
                            .push((event.clone(), HandlerKind::Goto(on.target.clone())));
                    }
                }
            }
        }

        // Check for duplicate entry/exit declarations
        let mut entry_count = 0;
        let mut exit_count = 0;
        for item in &state.items {
            match item {
                StateBodyItem::Entry(_) => {
                    entry_count += 1;
                    if entry_count > 1 {
                        self.err(
                            format!(
                                "duplicate entry handler in state '{}' of machine '{machine}'",
                                state.name
                            ),
                            state.span,
                        );
                    }
                }
                StateBodyItem::Exit(_) => {
                    exit_count += 1;
                    if exit_count > 1 {
                        self.err(
                            format!(
                                "duplicate exit handler in state '{}' of machine '{machine}'",
                                state.name
                            ),
                            state.span,
                        );
                    }
                }
                _ => {}
            }
        }

        // Check for conflicts
        let mut handled_events: HashSet<String> = HashSet::new();
        for (event, _) in &info.handlers {
            if !handled_events.insert(event.clone()) {
                self.err(
                    format!("duplicate handler for event '{event}' in state '{}' of machine '{machine}'", state.name),
                    state.span,
                );
            }
        }

        // Check defer + handle conflicts
        for event in &info.deferred {
            if handled_events.contains(event) {
                self.err(
                    format!("event '{event}' cannot be both deferred and handled in state '{}' of machine '{machine}'", state.name),
                    state.span,
                );
            }
            if info.ignored.contains(event) {
                self.err(
                    format!("event '{event}' cannot be both deferred and ignored in state '{}' of machine '{machine}'", state.name),
                    state.span,
                );
            }
        }

        info
    }

    fn register_function(&mut self, f: &FunDecl, machine: Option<&str>) {
        let params: Vec<(String, PResolvedType)> = f
            .params
            .iter()
            .map(|p| (p.name.clone(), self.resolve_type_at(&p.ty, p.span)))
            .collect();

        // Check duplicate param names
        let mut seen = HashSet::new();
        for (name, _) in &params {
            if !seen.insert(name.clone()) {
                self.err(
                    format!("duplicate parameter name '{name}' in function '{}'", f.name),
                    f.span,
                );
            }
        }

        let ret_type = f.ret_type.as_ref().map(|t| self.resolve_type_at(t, f.span));

        // Check for duplicate function definitions (within the same scope)
        let key = if let Some(m) = machine {
            format!("{}::{}", m, f.name)
        } else {
            f.name.clone()
        };
        if self.functions.contains_key(&key) {
            if let Some(m) = machine {
                self.err(
                    format!("duplicate function '{}' in machine '{m}'", f.name),
                    f.span,
                );
            } else {
                self.err(format!("duplicate function '{}'", f.name), f.span);
            }
        }

        // Insert with qualified key for duplicate checking
        self.functions.insert(
            key,
            FunctionInfo {
                params: params.clone(),
                ret_type: ret_type.clone(),
                is_foreign: f.is_foreign,
                can_send: false,
                can_raise: false,
                can_change_state: false,
                can_create: false,
                can_receive: false,
                is_nondeterministic: false,
            },
        );
        // Also insert with simple name for lookup
        self.functions.insert(
            f.name.clone(),
            FunctionInfo {
                params,
                ret_type,
                is_foreign: f.is_foreign,
                can_send: false,
                can_raise: false,
                can_change_state: false,
                can_create: false,
                can_receive: false,
                is_nondeterministic: false,
            },
        );
    }

    // ---- Type resolution ----

    fn resolve_type(&self, ty: &PType) -> PResolvedType {
        match ty {
            PType::Bool => PResolvedType::Bool,
            PType::Int => PResolvedType::Int,
            PType::Float => PResolvedType::Float,
            PType::StringType => PResolvedType::String,
            PType::Event => PResolvedType::Event,
            PType::Machine => PResolvedType::Machine,
            PType::Data => PResolvedType::Data,
            PType::Any => PResolvedType::Any,
            PType::Seq(inner) => PResolvedType::Seq(Box::new(self.resolve_type(inner))),
            PType::Set(inner) => PResolvedType::Set(Box::new(self.resolve_type(inner))),
            PType::Map(k, v) => PResolvedType::Map(
                Box::new(self.resolve_type(k)),
                Box::new(self.resolve_type(v)),
            ),
            PType::Tuple(ts) => {
                PResolvedType::Tuple(ts.iter().map(|t| self.resolve_type(t)).collect())
            }
            PType::NamedTuple(fields) => PResolvedType::NamedTuple(
                fields
                    .iter()
                    .map(|(n, t)| (n.clone(), self.resolve_type(t)))
                    .collect(),
            ),
            PType::Named(name) => {
                if let Some(resolved) = self.typedefs.get(name) {
                    PResolvedType::TypeDef(name.clone(), Box::new(resolved.clone()))
                } else if self.enums.contains_key(name) {
                    PResolvedType::Enum(name.clone())
                } else if self.permission_names.contains(name) {
                    PResolvedType::Permission(name.clone())
                } else {
                    // An event set or event, or an undeclared name (resolve_type_at reports
                    // those). Both resolve as foreign types, which are nominal: a value fits
                    // a variable of its own event set only, where P also lets it fit a
                    // variable whose event set is a subset of its own.
                    PResolvedType::Foreign(name.clone())
                }
            }
        }
    }

    /// Resolves a type written at `span`, reporting the names in it that no
    /// declaration has (see `report_unknown_type_names`).
    fn resolve_type_at(&mut self, ty: &PType, span: Span) -> PResolvedType {
        self.report_unknown_type_names(ty, span);
        self.resolve_type(ty)
    }

    /// Reports each name in `ty` that names nothing P accepts as a type: an
    /// enum, typedef, event set, machine, interface or event. Every name is
    /// declared before any type is resolved, so whatever is missing here is
    /// missing from the program.
    fn report_unknown_type_names(&mut self, ty: &PType, span: Span) {
        let mut names = Vec::new();
        named_types(ty, &mut names);
        for name in names {
            let declared = self.typedefs.contains_key(&name)
                || self.enums.contains_key(&name)
                || self.permission_names.contains(&name)
                || self.event_type_names.contains(&name);
            if !declared && self.unknown_type_names.insert((name.clone(), span)) {
                self.err(
                    format!(
                        "could not find enum, typedef, event set, machine, or interface '{name}'"
                    ),
                    span,
                );
            }
        }
    }

    fn check_named_tuple_fields(&mut self, decl: &TopDecl) {
        match decl {
            TopDecl::MachineDecl(m) | TopDecl::SpecMachineDecl(m) => {
                for var in &m.body.vars {
                    self.check_type_for_dup_fields(&var.ty, var.span);
                }
            }
            _ => {}
        }
    }

    fn check_type_for_dup_fields(&mut self, ty: &PType, span: Span) {
        if let PType::NamedTuple(fields) = ty {
            let mut seen = HashSet::new();
            for (name, _) in fields {
                if !seen.insert(name.clone()) {
                    self.err(
                        format!("duplicate field name '{name}' in named tuple"),
                        span,
                    );
                }
            }
        }
    }

    // ---- Phase 3: Machine validation ----

    fn validate_event_handler_names(&mut self) {
        // Check that all event names in handlers refer to declared events
        // This runs after all events are registered (safe for multi-file programs)
        let machine_names: Vec<String> = self.machines.keys().cloned().collect();
        for mname in &machine_names {
            let machine = self.machines.get(mname).unwrap().clone();
            for (state_name, handler) in &machine.state_handlers {
                for (event, _) in &handler.handlers {
                    if event != "null"
                        && event != "halt"
                        && !self.events.contains_key(event)
                        && !self.event_sets.contains_key(event)
                    {
                        self.err(
                            format!("unknown event '{event}' in handler of state '{state_name}' in machine '{mname}'"),
                            handler.span,
                        );
                    }
                }
                for event in &handler.deferred {
                    if event != "halt"
                        && !self.events.contains_key(event)
                        && !self.event_sets.contains_key(event)
                    {
                        self.err(
                            format!("unknown event '{event}' in defer of state '{state_name}' in machine '{mname}'"),
                            handler.span,
                        );
                    }
                }
                for event in &handler.ignored {
                    if event != "halt"
                        && !self.events.contains_key(event)
                        && !self.event_sets.contains_key(event)
                    {
                        self.err(
                            format!("unknown event '{event}' in ignore of state '{state_name}' in machine '{mname}'"),
                            handler.span,
                        );
                    }
                }
            }
        }
    }

    fn validate_machine(&mut self, name: &str) {
        let machine = self.machines.get(name).unwrap().clone();

        // Must have a start state
        if machine.start_state.is_none() {
            self.err(
                format!("machine '{name}' does not have a start state"),
                machine.span,
            );
        }

        // Validate goto targets exist
        for (state_name, handler) in &machine.state_handlers {
            for (event, kind) in &handler.handlers {
                if let HandlerKind::Goto(target) = kind
                    && !machine.states.contains(target)
                {
                    self.err(
                        format!("state '{target}' referenced in transition from '{state_name}' on event '{event}' does not exist in machine '{name}'"),
                        handler.span,
                    );
                }
            }

            // Validate events exist
            for (event, _) in &handler.handlers {
                if event != "null"
                    && event != "halt"
                    && !self.events.contains_key(event)
                    && !self.event_sets.contains_key(event)
                {
                    // Could be a valid event not yet seen; skip for now
                }
            }
        }

        // Spec machine restrictions
        if machine.is_spec {
            for (state_name, handler) in &machine.state_handlers {
                for event in &handler.deferred {
                    self.err(
                        format!("spec machine '{name}' cannot defer events (state '{state_name}', event '{event}')"),
                        handler.span,
                    );
                }
            }
        }
    }

    // ---- Phase 4: Check declaration bodies ----

    fn check_decl_bodies(&mut self, decl: &TopDecl) {
        match decl {
            TopDecl::MachineDecl(m) | TopDecl::SpecMachineDecl(m) => {
                self.check_machine_bodies(m);
            }
            TopDecl::FunDecl(f) => {
                if let Some(body) = &f.body {
                    let ctx = FnContext {
                        machine: None,
                        is_spec: false,
                        fn_name: f.name.clone(),
                        ret_type: f.ret_type.as_ref().map(|t| self.resolve_type(t)),
                        in_loop: false,
                        is_entry: false,
                        is_exit: false,
                        is_handler: false,
                    };
                    let mut locals = HashMap::new();
                    for p in &f.params {
                        locals.insert(p.name.clone(), self.resolve_type_at(&p.ty, p.span));
                    }
                    self.check_function_body(body, &ctx, &mut locals);

                    // Return path analysis
                    if f.ret_type.is_some() && !self.all_paths_return(&body.stmts) {
                        self.err(
                            format!("not all code paths return a value in function '{}'", f.name),
                            f.span,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn check_machine_bodies(&mut self, m: &MachineDecl) {
        let machine = self.machines.get(&m.name).cloned().unwrap();

        // Check function bodies
        for f in &m.body.funs {
            if let Some(body) = &f.body {
                let ctx = FnContext {
                    machine: Some(m.name.clone()),
                    is_spec: machine.is_spec,
                    fn_name: f.name.clone(),
                    ret_type: f.ret_type.as_ref().map(|t| self.resolve_type(t)),
                    in_loop: false,
                    is_entry: false,
                    is_exit: false,
                    is_handler: false,
                };
                let mut locals = HashMap::new();
                for p in &f.params {
                    locals.insert(p.name.clone(), self.resolve_type_at(&p.ty, p.span));
                }
                self.check_function_body(body, &ctx, &mut locals);

                // Return path analysis
                if f.ret_type.is_some() && !self.all_paths_return(&body.stmts) {
                    self.err(
                        format!(
                            "not all code paths return a value in function '{}::{}'",
                            m.name, f.name
                        ),
                        f.span,
                    );
                }
            }
        }

        // Check state entry/exit/handler bodies
        for state in &m.body.states {
            for item in &state.items {
                match item {
                    StateBodyItem::Entry(ee) => {
                        if let Some(fun_name) = &ee.fun_name {
                            // A named entry must exist. What it takes is checked against
                            // the payloads that reach it, at each transition (below).
                            if !machine.functions.contains(fun_name)
                                && !self.functions.contains_key(fun_name)
                            {
                                self.err(
                                    format!(
                                        "entry function '{fun_name}' not found in machine '{}'",
                                        m.name
                                    ),
                                    ee.span,
                                );
                            }
                        }
                        if let Some(handler) = &ee.anon_handler {
                            let ctx = FnContext {
                                machine: Some(m.name.clone()),
                                is_spec: machine.is_spec,
                                fn_name: format!("{}::{}::entry", m.name, state.name),
                                ret_type: None,
                                in_loop: false,
                                is_entry: true,
                                is_exit: false,
                                is_handler: true,
                            };
                            let mut locals = HashMap::new();
                            if let Some(p) = &handler.param {
                                locals.insert(p.name.clone(), self.resolve_type_at(&p.ty, p.span));
                            }
                            self.check_function_body(&handler.body, &ctx, &mut locals);
                        }
                    }
                    StateBodyItem::Exit(ee) => {
                        if let Some(fun_name) = &ee.fun_name {
                            if !machine.functions.contains(fun_name)
                                && !self.functions.contains_key(fun_name)
                            {
                                self.err(
                                    format!(
                                        "exit function '{fun_name}' not found in machine '{}'",
                                        m.name
                                    ),
                                    ee.span,
                                );
                            }
                            // Exit functions must have 0 parameters
                            if let Some(fi) = self.functions.get(fun_name)
                                && !fi.params.is_empty()
                            {
                                self.err(
                                    format!("exit function '{fun_name}' must have no parameters"),
                                    ee.span,
                                );
                            }
                        }
                        if let Some(handler) = &ee.anon_handler {
                            if handler.param.is_some() {
                                self.err("exit handler cannot have parameters", ee.span);
                            }
                            let ctx = FnContext {
                                machine: Some(m.name.clone()),
                                is_spec: machine.is_spec,
                                fn_name: format!("{}::{}::exit", m.name, state.name),
                                ret_type: None,
                                in_loop: false,
                                is_entry: false,
                                is_exit: true,
                                is_handler: true,
                            };
                            let mut locals = HashMap::new();
                            self.check_function_body(&handler.body, &ctx, &mut locals);
                        }
                    }
                    StateBodyItem::OnEventDoAction(on) => {
                        // null is a valid event for default handler

                        if let Some(fun_name) = &on.fun_name {
                            if !machine.functions.contains(fun_name)
                                && !self.functions.contains_key(fun_name)
                            {
                                self.err(
                                    format!(
                                        "handler function '{fun_name}' not found in machine '{}'",
                                        m.name
                                    ),
                                    on.span,
                                );
                            }
                            let params = self.callee_param_types(fun_name, &m.name);
                            self.check_handler_payloads(
                                &on.events,
                                params,
                                &format!("function '{fun_name}'"),
                                on.span,
                            );
                        }
                        if let Some(handler) = &on.anon_handler {
                            let params = handler
                                .param
                                .iter()
                                .map(|p| self.resolve_type_at(&p.ty, p.span))
                                .collect();
                            self.check_handler_payloads(
                                &on.events,
                                Some(params),
                                "the handler",
                                on.span,
                            );
                        }
                        if let Some(handler) = &on.anon_handler {
                            let ctx = FnContext {
                                machine: Some(m.name.clone()),
                                is_spec: machine.is_spec,
                                fn_name: format!("{}::{}::on_do", m.name, state.name),
                                ret_type: None,
                                in_loop: false,
                                is_entry: false,
                                is_exit: false,
                                is_handler: true,
                            };
                            let mut locals = HashMap::new();
                            if let Some(p) = &handler.param {
                                locals.insert(p.name.clone(), self.resolve_type_at(&p.ty, p.span));
                            }
                            self.check_function_body(&handler.body, &ctx, &mut locals);
                        }
                    }
                    StateBodyItem::OnEventGotoState(on) => {
                        for event in &on.events {
                            if event == "null" && machine.is_spec {
                                self.err("spec machine cannot transition on null event", on.span);
                            }
                        }

                        let entry = machine
                            .state_handlers
                            .get(&on.target)
                            .map(|target| &target.entry);
                        let params = entry.and_then(|entry| self.entry_param_types(&m.name, entry));
                        let entry_of = format!("the entry of state '{}'", on.target);
                        self.check_handler_payloads(&on.events, params, &entry_of, on.span);

                        if let Some(fun_name) = &on.with_fun_name {
                            if !machine.functions.contains(fun_name)
                                && !self.functions.contains_key(fun_name)
                            {
                                self.err(
                                    format!("transition function '{fun_name}' not found in machine '{}'", m.name),
                                    on.span,
                                );
                            }
                            let params = self.callee_param_types(fun_name, &m.name);
                            self.check_handler_payloads(
                                &on.events,
                                params,
                                &format!("function '{fun_name}'"),
                                on.span,
                            );
                        }
                        if let Some(handler) = &on.with_anon_handler {
                            let params = handler
                                .param
                                .iter()
                                .map(|p| self.resolve_type_at(&p.ty, p.span))
                                .collect();
                            self.check_handler_payloads(
                                &on.events,
                                Some(params),
                                "the handler",
                                on.span,
                            );
                        }
                        if let Some(handler) = &on.with_anon_handler {
                            let ctx = FnContext {
                                machine: Some(m.name.clone()),
                                is_spec: machine.is_spec,
                                fn_name: format!("{}::{}::goto_with", m.name, state.name),
                                ret_type: None,
                                in_loop: false,
                                is_entry: false,
                                is_exit: false, // goto-with handlers can use receive
                                is_handler: true,
                            };
                            let mut locals = HashMap::new();
                            if let Some(p) = &handler.param {
                                locals.insert(p.name.clone(), self.resolve_type_at(&p.ty, p.span));
                            }
                            self.check_function_body(&handler.body, &ctx, &mut locals);
                        }
                    }
                    StateBodyItem::Defer(_, _) | StateBodyItem::Ignore(_, _) => {}
                }
            }
        }
    }

    // ---- Function body type checking ----

    fn check_function_body(
        &mut self,
        body: &FunctionBody,
        ctx: &FnContext,
        locals: &mut HashMap<String, PResolvedType>,
    ) {
        // Register local variables
        for var in &body.var_decls {
            let ty = self.resolve_type_at(&var.ty, var.span);
            for name in &var.names {
                locals.insert(name.clone(), ty.clone());
            }
        }

        for stmt in &body.stmts {
            self.check_stmt(stmt, ctx, locals);
        }
    }

    /// P requires the condition of an `if` or `while` to be a `bool`, which a
    /// typedef of `bool` is. `any` and `void` pass, as they do for `assert`.
    fn check_condition(
        &mut self,
        statement: &str,
        cond: &Expr,
        ctx: &FnContext,
        locals: &mut HashMap<String, PResolvedType>,
    ) {
        let ty = self.infer_expr_type(cond, ctx, locals);
        if !matches!(
            ty.canonicalize(),
            PResolvedType::Bool | PResolvedType::Any | PResolvedType::Void
        ) {
            self.err(
                format!("{statement} condition must be bool, got {ty}"),
                cond.span(),
            );
        }
    }

    fn check_stmt(
        &mut self,
        stmt: &Stmt,
        ctx: &FnContext,
        locals: &mut HashMap<String, PResolvedType>,
    ) {
        match stmt {
            Stmt::Compound(stmts, _) => {
                for s in stmts {
                    self.check_stmt(s, ctx, locals);
                }
            }
            Stmt::Assert {
                expr,
                message,
                span,
            } => {
                let ty = self.infer_expr_type(expr, ctx, locals).canonicalize();
                if ty != PResolvedType::Bool
                    && ty != PResolvedType::Any
                    && ty != PResolvedType::Void
                {
                    self.err("assert condition must be bool", *span);
                }
                if let Some(msg) = message {
                    self.infer_expr_type(msg, ctx, locals);
                }
            }
            Stmt::Assume {
                expr,
                message,
                span,
            } => {
                let ty = self.infer_expr_type(expr, ctx, locals).canonicalize();
                if ty != PResolvedType::Bool
                    && ty != PResolvedType::Any
                    && ty != PResolvedType::Void
                {
                    self.err("assume condition must be bool", *span);
                }
                if let Some(msg) = message {
                    self.infer_expr_type(msg, ctx, locals);
                }
            }
            Stmt::Print { message, .. } => {
                self.infer_expr_type(message, ctx, locals);
            }
            Stmt::Return { value, span } => {
                if ctx.is_entry && value.is_some() {
                    self.err("entry handler cannot return a value", *span);
                }
                if let Some(val) = value {
                    let val_ty = self.infer_expr_type(val, ctx, locals);
                    if let Some(ret_ty) = &ctx.ret_type
                        && !ret_ty.is_assignable_from(&val_ty)
                        && val_ty != PResolvedType::Void
                    {
                        self.err(
                            format!("return type mismatch: expected {ret_ty}, got {val_ty}"),
                            *span,
                        );
                    }
                } else if ctx.ret_type.is_some() {
                    // Return without value in non-void function
                    // This is actually OK if raise/goto follows, handled by return path analysis
                }
            }
            Stmt::Break(span) => {
                if !ctx.in_loop {
                    self.err("break statement outside of loop", *span);
                }
            }
            Stmt::Continue(span) => {
                if !ctx.in_loop {
                    self.err("continue statement outside of loop", *span);
                }
            }
            Stmt::Assign {
                lvalue,
                rvalue,
                span,
            } => {
                // Check for set indexed assignment (not allowed)
                if let LValue::Index(base, _, _) = lvalue {
                    let base_ty = self.infer_lvalue_type(base, ctx, locals);
                    if matches!(base_ty.canonicalize(), PResolvedType::Set(_)) {
                        self.err("sets do not support indexed assignment", *span);
                    }
                }
                let lhs_ty = self.infer_lvalue_type(lvalue, ctx, locals);
                let rhs_ty = self.infer_expr_type(rvalue, ctx, locals);
                // Check for function-returning-nothing used in assignment
                if rhs_ty == PResolvedType::Void
                    && let Expr::FunCall(name, _, _) = rvalue
                    && let Some(fi) = self.functions.get(name)
                    && fi.ret_type.is_none()
                {
                    self.err(format!("function '{name}' does not return a value"), *span);
                }
                if lhs_ty != PResolvedType::Void
                    && rhs_ty != PResolvedType::Void
                    && lhs_ty != PResolvedType::Any
                    && rhs_ty != PResolvedType::Any
                    && !lhs_ty.is_assignable_from(&rhs_ty)
                {
                    self.err(
                        format!("type mismatch in assignment: cannot assign {rhs_ty} to {lhs_ty}"),
                        *span,
                    );
                }
            }
            Stmt::Insert {
                lvalue,
                index,
                value,
                span,
            } => {
                let lhs_ty = self.infer_lvalue_type(lvalue, ctx, locals);
                self.infer_expr_type(index, ctx, locals);
                self.infer_expr_type(value, ctx, locals);
                let _ = (lhs_ty, span); // Type checking for insert is complex, deferred
            }
            Stmt::AddToSet {
                lvalue,
                value,
                span,
            } => {
                let lhs_ty = self.infer_lvalue_type(lvalue, ctx, locals);
                let val_ty = self.infer_expr_type(value, ctx, locals);
                // Check: for set[T], value must be assignable to T
                if let PResolvedType::Set(elem_ty) = lhs_ty.canonicalize()
                    && val_ty != PResolvedType::Any
                    && val_ty != PResolvedType::Void
                    && !elem_ty.is_assignable_from(&val_ty)
                {
                    self.err(
                        format!("type mismatch: cannot add {val_ty} to set[{elem_ty}]"),
                        *span,
                    );
                }
            }
            Stmt::Remove { lvalue, key, .. } => {
                self.infer_lvalue_type(lvalue, ctx, locals);
                self.infer_expr_type(key, ctx, locals);
            }
            Stmt::While { cond, body, .. } => {
                self.check_condition("while", cond, ctx, locals);
                let loop_ctx = FnContext {
                    in_loop: true,
                    ..FnContext {
                        machine: ctx.machine.clone(),
                        is_spec: ctx.is_spec,
                        fn_name: ctx.fn_name.clone(),
                        ret_type: ctx.ret_type.clone(),
                        in_loop: true,
                        is_entry: ctx.is_entry,
                        is_exit: ctx.is_exit,
                        is_handler: ctx.is_handler,
                    }
                };
                self.check_stmt(body, &loop_ctx, locals);
            }
            Stmt::Foreach {
                item,
                collection,
                body,
                span,
                ..
            } => {
                let col_ty = self.infer_expr_type(collection, ctx, locals);
                // Infer iterator type from collection element type
                let elem_ty = match col_ty.canonicalize() {
                    PResolvedType::Seq(elem) => *elem,
                    PResolvedType::Set(elem) => *elem,
                    PResolvedType::Map(key, _) => *key,
                    PResolvedType::Any => PResolvedType::Any,
                    other => {
                        self.err(
                            format!(
                                "foreach requires a collection (seq, set, or map), got {other}"
                            ),
                            *span,
                        );
                        PResolvedType::Any
                    }
                };
                // Iterator variable must be already declared
                if !locals.contains_key(item) {
                    // Check if it's a machine field
                    let is_field = ctx
                        .machine
                        .as_ref()
                        .and_then(|m| self.machines.get(m))
                        .is_some_and(|mi| mi.fields.iter().any(|(n, _)| n == item));
                    if !is_field {
                        self.err(
                            format!("undeclared foreach iterator variable '{item}'"),
                            *span,
                        );
                    }
                }
                // Check if iterator variable type matches collection element type
                if let Some(declared_ty) = locals.get(item)
                    && *declared_ty != PResolvedType::Any
                    && elem_ty != PResolvedType::Any
                    && !declared_ty.is_assignable_from(&elem_ty)
                {
                    self.err(format!(
                            "foreach iterator '{item}' declared as {declared_ty} but collection has element type {elem_ty}"
                        ), *span);
                }
                locals.insert(item.clone(), elem_ty);
                let loop_ctx = FnContext {
                    machine: ctx.machine.clone(),
                    is_spec: ctx.is_spec,
                    fn_name: ctx.fn_name.clone(),
                    ret_type: ctx.ret_type.clone(),
                    in_loop: true,
                    is_entry: ctx.is_entry,
                    is_exit: ctx.is_exit,
                    is_handler: ctx.is_handler,
                };
                self.check_stmt(body, &loop_ctx, locals);
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                self.check_condition("if", cond, ctx, locals);
                self.check_stmt(then_branch, ctx, locals);
                if let Some(eb) = else_branch {
                    self.check_stmt(eb, ctx, locals);
                }
            }
            Stmt::CtorStmt {
                interface,
                args,
                span,
            } => {
                if ctx.is_spec {
                    self.err_in_spec(ctx, "create machines", *span);
                }
                let mut arg_types = Vec::new();
                for arg in args {
                    arg_types.push(self.infer_expr_type(arg, ctx, locals));
                }
                // Check interface exists
                if !self.interfaces.contains_key(interface)
                    && !self.machines.contains_key(interface)
                {
                    self.err(format!("unknown machine/interface '{interface}'"), *span);
                    return; // as in P, no payload check against a missing declaration
                }
                // Cannot create spec machines
                if let Some(m) = self.machines.get(interface)
                    && m.is_spec
                {
                    self.err(format!("cannot create spec machine '{interface}'"), *span);
                }
                // Check payload matches machine entry parameter
                let expected_payload = self.interfaces.get(interface).and_then(|p| p.clone());
                match (&expected_payload, arg_types.len()) {
                    (Some(expected), 0) => {
                        self.err(
                            format!("machine '{interface}' requires a payload of type {expected}"),
                            *span,
                        );
                    }
                    (None, n) if n > 0 => {
                        self.err(
                            format!("machine '{interface}' does not accept a payload"),
                            *span,
                        );
                    }
                    (Some(expected), _) => {
                        let actual = if arg_types.len() == 1 {
                            arg_types[0].clone()
                        } else {
                            PResolvedType::Tuple(arg_types)
                        };
                        if actual != PResolvedType::Any
                            && actual != PResolvedType::Void
                            && !expected.is_assignable_from(&actual)
                        {
                            self.err(
                                format!(
                                    "machine '{interface}' expects payload {expected}, got {actual}"
                                ),
                                *span,
                            );
                        }
                    }
                    _ => {}
                }
            }
            Stmt::FunCall { name, args, span } => {
                let arg_types: Vec<PResolvedType> = args
                    .iter()
                    .map(|arg| self.infer_expr_type(arg, ctx, locals))
                    .collect();
                if !self.functions.contains_key(name) && !self.enum_elements.contains_key(name) {
                    self.err(format!("undefined function '{name}'"), *span);
                } else if let Some(params) = self.callee_params(name, ctx.machine.as_deref()) {
                    self.check_call_args(name, &params, &arg_types, *span);
                }
            }
            Stmt::Raise { event, args, span } => {
                if ctx.is_exit {
                    self.err("cannot raise event in exit handler", *span);
                }
                let _ev_ty = self.infer_expr_type(event, ctx, locals);
                // Check for raising null event
                if matches!(event, Expr::NullLit(_))
                    || matches!(event, Expr::Iden(n, _) if n == "null")
                {
                    self.err("cannot raise the null event", *span);
                }
                // Check payload matches event declaration
                let mut arg_types = Vec::new();
                for arg in args {
                    arg_types.push(self.infer_expr_type(arg, ctx, locals));
                }
                if let Expr::Iden(name, _) = event {
                    let ev_payload = self.events.get(name).and_then(|e| e.payload.clone());
                    if let Some(expected) = ev_payload {
                        if arg_types.is_empty() {
                            self.err(
                                format!(
                                    "event '{name}' requires a payload but raise provides none"
                                ),
                                *span,
                            );
                        } else {
                            let actual = if arg_types.len() == 1 {
                                arg_types[0].clone()
                            } else {
                                PResolvedType::Tuple(arg_types)
                            };
                            if actual != PResolvedType::Any && !expected.is_assignable_from(&actual)
                            {
                                self.err(format!(
                                    "raise event '{name}' payload type mismatch: expected {expected}, got {actual}"
                                ), *span);
                            }
                        }
                    }
                }
            }
            Stmt::Send {
                target,
                event,
                args,
                span,
            } => {
                if ctx.is_spec {
                    self.err_in_spec(ctx, "send events", *span);
                }
                // Check for sending null event
                if matches!(event, Expr::NullLit(_))
                    || matches!(event, Expr::Iden(n, _) if n == "null")
                {
                    self.err("cannot send the null event", *span);
                }
                self.infer_expr_type(target, ctx, locals);
                self.infer_expr_type(event, ctx, locals);
                // Check send payload matches event declaration
                let mut send_arg_types = Vec::new();
                for arg in args {
                    send_arg_types.push(self.infer_expr_type(arg, ctx, locals));
                }
                if let Expr::Iden(name, _) = event {
                    let ev_payload = self.events.get(name).and_then(|e| e.payload.clone());
                    let ev_exists = self.events.contains_key(name);
                    if ev_exists {
                        match (&ev_payload, send_arg_types.len()) {
                            (Some(_expected), 0) => {
                                self.err(
                                    format!(
                                        "event '{name}' requires a payload but send provides none"
                                    ),
                                    *span,
                                );
                            }
                            (None, n) if n > 0 => {
                                self.err(
                                    format!("event '{name}' has no payload but send provides one"),
                                    *span,
                                );
                            }
                            (Some(expected), _) => {
                                let actual = if send_arg_types.len() == 1 {
                                    send_arg_types[0].clone()
                                } else {
                                    PResolvedType::Tuple(send_arg_types)
                                };
                                if actual != PResolvedType::Any
                                    && !expected.is_assignable_from(&actual)
                                {
                                    self.err(format!(
                                        "send event '{name}' payload type mismatch: expected {expected}, got {actual}"
                                    ), *span);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Stmt::Announce { event, args, span } => {
                if ctx.is_spec {
                    self.err_in_spec(ctx, "announce events", *span);
                }
                self.infer_expr_type(event, ctx, locals);
                for arg in args {
                    self.infer_expr_type(arg, ctx, locals);
                }
            }
            Stmt::Goto {
                state,
                payload,
                span,
            } => {
                if ctx.is_exit {
                    self.err("cannot use goto in exit handler", *span);
                }
                // As in P: a missing state is reported before the payload's own
                // errors, a payload that does not fit the state's entry after them.
                let mut entry = None;
                if let Some(machine_name) = &ctx.machine
                    && let Some(machine) = self.machines.get(machine_name)
                {
                    if machine.states.contains(state) {
                        entry = machine.state_handlers.get(state).map(|sh| sh.entry.clone());
                    } else {
                        self.err(
                            format!("undefined state '{state}' in machine '{machine_name}'"),
                            *span,
                        );
                    }
                }
                let payload_types: Vec<PResolvedType> = payload
                    .iter()
                    .map(|arg| self.infer_expr_type(arg, ctx, locals))
                    .collect();
                if let (Some(machine_name), Some(entry)) = (&ctx.machine, entry)
                    && let Some(params) = self.entry_param_types(machine_name, &entry)
                {
                    self.check_goto_payload(state, params.first(), &payload_types, *span);
                }
            }
            Stmt::Receive { cases, span } => {
                if ctx.is_spec {
                    self.err_in_spec(ctx, "use receive", *span);
                }
                for case in cases {
                    for event in &case.events {
                        if !self.events.contains_key(event) {
                            self.err(
                                format!("unknown event '{event}' in receive case"),
                                case.span,
                            );
                        }
                    }
                    if let Some(param) = &case.handler.param {
                        let mut case_locals = locals.clone();
                        case_locals.insert(
                            param.name.clone(),
                            self.resolve_type_at(&param.ty, param.span),
                        );
                        self.check_function_body(&case.handler.body, ctx, &mut case_locals);
                    } else {
                        let mut case_locals = locals.clone();
                        self.check_function_body(&case.handler.body, ctx, &mut case_locals);
                    }
                }
            }
            Stmt::NoStmt(_) => {}
        }
    }

    // ---- Calls and goto payloads ----

    /// Parameters of the function a call to `name` from `machine` resolves to,
    /// as in P: the machine's own method, else the global function. Types are
    /// resolved now, when typedefs declared later or in another file are known.
    /// Any other function Party accepts by name keeps its registered signature.
    fn callee_params(
        &self,
        name: &str,
        machine: Option<&str>,
    ) -> Option<Vec<(String, PResolvedType)>> {
        let decl = machine
            .and_then(|m| self.machine_funs_ast.get(&format!("{m}::{name}")))
            .or_else(|| self.global_funs_ast.get(name));
        match decl {
            Some(f) => Some(
                f.params
                    .iter()
                    .map(|p| (p.name.clone(), self.resolve_type(&p.ty)))
                    .collect(),
            ),
            None => self.functions.get(name).map(|fi| fi.params.clone()),
        }
    }

    /// Parameter types of a state's entry in `machine`, resolved now. None when
    /// it names an unknown function, which is reported elsewhere.
    fn entry_param_types(&self, machine: &str, entry: &EntryDecl) -> Option<Vec<PResolvedType>> {
        match entry {
            EntryDecl::Inline(param) => {
                Some(param.iter().map(|ty| self.resolve_type(ty)).collect())
            }
            EntryDecl::Named(fun) => self
                .callee_params(fun, Some(machine))
                .map(|params| params.into_iter().map(|(_, ty)| ty).collect()),
        }
    }

    /// The parameter types of the function `name` names in `machine`.
    fn callee_param_types(&self, name: &str, machine: &str) -> Option<Vec<PResolvedType>> {
        self.callee_params(name, Some(machine))
            .map(|params| params.into_iter().map(|(_, ty)| ty).collect())
    }

    /// As P validates a transition: what each of `events` carries must suit
    /// `receiver`, the function that is given it, whose parameter types are
    /// `params` (None when it is unknown, which is reported elsewhere). A
    /// receiver without a parameter takes any payload; an event without one
    /// carries null; a one-element tuple may stand for its element.
    fn check_handler_payloads(
        &mut self,
        events: &[String],
        params: Option<Vec<PResolvedType>>,
        receiver: &str,
        span: Span,
    ) {
        let Some([expected]) = params.as_deref() else {
            return;
        };
        for event in events {
            let Some(info) = self.events.get(event) else {
                continue; // unknown events are reported elsewhere
            };
            let actual = info.payload.clone().unwrap_or(PResolvedType::Null);
            if !can_check_argument(expected, &actual) || expected.is_assignable_from(&actual) {
                continue;
            }
            if let PResolvedType::Tuple(elements) = actual.canonicalize()
                && let [element] = elements.as_slice()
                && expected.is_assignable_from(element)
            {
                continue;
            }
            self.err(
                format!("event '{event}' payload type mismatch: {receiver} expects {expected}, got {actual}"),
                span,
            );
        }
    }

    /// As P checks a call: the argument count first, then each argument's type.
    fn check_call_args(
        &mut self,
        name: &str,
        params: &[(String, PResolvedType)],
        arg_types: &[PResolvedType],
        span: Span,
    ) {
        if params.len() != arg_types.len() {
            self.err(
                format!(
                    "function '{name}' expects {} arguments, got {}",
                    params.len(),
                    arg_types.len()
                ),
                span,
            );
            return;
        }
        for ((param, expected), actual) in params.iter().zip(arg_types) {
            if can_check_argument(expected, actual) && !expected.is_assignable_from(actual) {
                self.err(
                    format!("function '{name}' argument '{param}' type mismatch: expected {expected}, got {actual}"),
                    span,
                );
            }
        }
    }

    /// An entry takes at most one parameter, so a goto passes exactly one value
    /// to a state whose entry has a parameter, and none to any other state.
    fn check_goto_payload(
        &mut self,
        state: &str,
        expected: Option<&PResolvedType>,
        payload_types: &[PResolvedType],
        span: Span,
    ) {
        match (expected, payload_types) {
            (None, []) => {}
            (None, _) => {
                self.err(
                    format!("goto '{state}' provides a payload but the state's entry takes none"),
                    span,
                );
            }
            (Some(expected), []) => {
                self.err(
                    format!("goto '{state}' requires payload of type {expected}"),
                    span,
                );
            }
            (Some(expected), [actual]) => {
                if can_check_argument(expected, actual) && !expected.is_assignable_from(actual) {
                    self.err(format!("goto '{state}' payload type mismatch: expected {expected}, got {actual}"), span);
                }
            }
            (Some(expected), values) => {
                self.err(
                    format!(
                        "goto '{state}' takes one payload of type {expected}, got {} values",
                        values.len()
                    ),
                    span,
                );
            }
        }
    }

    // ---- Expression type inference ----

    fn infer_expr_type(
        &mut self,
        expr: &Expr,
        ctx: &FnContext,
        locals: &HashMap<String, PResolvedType>,
    ) -> PResolvedType {
        match expr {
            Expr::IntLit(_, _) => PResolvedType::Int,
            Expr::FloatLit(_, _) => PResolvedType::Float,
            Expr::BoolLit(_, _) => PResolvedType::Bool,
            Expr::StringLit(_, _) => PResolvedType::String,
            Expr::NullLit(_) => PResolvedType::Null,
            Expr::This(_) => PResolvedType::Machine,
            Expr::HaltEvent(_) => PResolvedType::Event,
            Expr::Nondet(_) | Expr::FairNondet(_) => PResolvedType::Bool,

            Expr::Iden(name, span) => {
                // Check locals, then machine fields, then enum elements, then events
                if let Some(ty) = locals.get(name) {
                    return ty.clone();
                }
                if let Some(machine_name) = &ctx.machine
                    && let Some(machine) = self.machines.get(machine_name)
                    && let Some((_, ty)) = machine.fields.iter().find(|(n, _)| n == name)
                {
                    return ty.clone();
                }
                if let Some(enum_name) = self.enum_elements.get(name) {
                    return PResolvedType::Enum(enum_name.clone());
                }
                if self.events.contains_key(name) {
                    return PResolvedType::Event;
                }
                // Could be a machine/interface reference
                if self.machines.contains_key(name) || self.interfaces.contains_key(name) {
                    return PResolvedType::Machine;
                }
                // Check if it's a global param
                if let Some(ty) = self.global_params.get(name) {
                    return ty.clone();
                }
                // Check if it's a known typedef or event set
                if self.typedefs.contains_key(name) || self.event_sets.contains_key(name) {
                    return PResolvedType::Any;
                }
                // Check global functions (can be used as values in some contexts)
                if self.functions.contains_key(name) {
                    return PResolvedType::Any;
                }
                // Undefined variable
                self.err(format!("undefined variable '{name}'"), *span);
                PResolvedType::Any
            }

            Expr::UnnamedTuple(fields, _) => {
                let types: Vec<_> = fields
                    .iter()
                    .map(|f| self.infer_expr_type(f, ctx, locals))
                    .collect();
                PResolvedType::Tuple(types)
            }
            Expr::NamedTuple(fields, span) => {
                // Check for duplicate field names
                let mut seen = HashSet::new();
                for (name, _) in fields {
                    if !seen.insert(name.clone()) {
                        self.err(
                            format!("duplicate field name '{name}' in named tuple expression"),
                            *span,
                        );
                    }
                }
                let types: Vec<_> = fields
                    .iter()
                    .map(|(n, f)| (n.clone(), self.infer_expr_type(f, ctx, locals)))
                    .collect();
                PResolvedType::NamedTuple(types)
            }

            Expr::NamedTupleAccess(base, field, span) => {
                let base_ty = self.infer_expr_type(base, ctx, locals);
                match base_ty.canonicalize() {
                    PResolvedType::NamedTuple(fields) => {
                        if let Some((_, ty)) = fields.iter().find(|(n, _)| n == field) {
                            ty.clone()
                        } else {
                            self.err(format!("field '{field}' not found in named tuple"), *span);
                            PResolvedType::Any
                        }
                    }
                    PResolvedType::Any => PResolvedType::Any,
                    _ => {
                        self.err(
                            format!("cannot access field '{field}' on type {base_ty}"),
                            *span,
                        );
                        PResolvedType::Any
                    }
                }
            }

            Expr::TupleAccess(base, idx, span) => {
                let base_ty = self.infer_expr_type(base, ctx, locals);
                match base_ty.canonicalize() {
                    PResolvedType::Tuple(fields) => {
                        if *idx < fields.len() {
                            fields[*idx].clone()
                        } else {
                            self.err(format!("tuple index {idx} out of bounds"), *span);
                            PResolvedType::Any
                        }
                    }
                    PResolvedType::Any => PResolvedType::Any,
                    _ => {
                        self.err(
                            format!("cannot access index {idx} on type {base_ty}"),
                            *span,
                        );
                        PResolvedType::Any
                    }
                }
            }

            Expr::SeqMapAccess(base, index, span) => {
                let base_ty = self.infer_expr_type(base, ctx, locals);
                let idx_ty = self.infer_expr_type(index, ctx, locals);
                match base_ty.canonicalize() {
                    PResolvedType::Seq(elem) => {
                        if !matches!(
                            idx_ty.canonicalize(),
                            PResolvedType::Int | PResolvedType::Any
                        ) {
                            self.err(format!("sequence index must be int, got {idx_ty}"), *span);
                        }
                        *elem
                    }
                    PResolvedType::Map(key, val) => {
                        if idx_ty != PResolvedType::Any
                            && *key != PResolvedType::Any
                            && !key.is_assignable_from(&idx_ty)
                        {
                            self.err(
                                format!("map key type mismatch: expected {key}, got {idx_ty}"),
                                *span,
                            );
                        }
                        *val
                    }
                    PResolvedType::Any => PResolvedType::Any,
                    _ => PResolvedType::Any,
                }
            }

            Expr::Keys(base, _) => {
                let base_ty = self.infer_expr_type(base, ctx, locals);
                match base_ty.canonicalize() {
                    PResolvedType::Map(k, _) => PResolvedType::Seq(k),
                    _ => PResolvedType::Seq(Box::new(PResolvedType::Any)),
                }
            }
            Expr::Values(base, _) => {
                let base_ty = self.infer_expr_type(base, ctx, locals);
                match base_ty.canonicalize() {
                    PResolvedType::Map(_, v) => PResolvedType::Seq(v),
                    _ => PResolvedType::Seq(Box::new(PResolvedType::Any)),
                }
            }
            Expr::Sizeof(base, _) => {
                self.infer_expr_type(base, ctx, locals);
                PResolvedType::Int
            }
            Expr::Default(ty, span) => self.resolve_type_at(ty, *span),

            Expr::New(interface, args, span) => {
                if ctx.is_spec {
                    self.err_in_spec(ctx, "create machines", *span);
                }
                // Cannot create spec machines
                if let Some(m) = self.machines.get(interface)
                    && m.is_spec
                {
                    self.err(format!("cannot create spec machine '{interface}'"), *span);
                }
                let mut new_arg_types = Vec::new();
                for arg in args {
                    new_arg_types.push(self.infer_expr_type(arg, ctx, locals));
                }
                if !self.interfaces.contains_key(interface)
                    && !self.machines.contains_key(interface)
                {
                    // As in P: after the arguments' own errors, and with no payload
                    // check or assignment check against a missing declaration.
                    self.err(format!("unknown machine/interface '{interface}'"), *span);
                    return PResolvedType::Any;
                }
                // Check payload matches machine entry parameter
                let expected = self.interfaces.get(interface).and_then(|p| p.clone());
                match (&expected, new_arg_types.len()) {
                    (Some(exp), 0) => {
                        self.err(
                            format!("machine '{interface}' requires a payload of type {exp}"),
                            *span,
                        );
                    }
                    (None, n) if n > 0 => {
                        self.err(
                            format!("machine '{interface}' does not accept a payload"),
                            *span,
                        );
                    }
                    (Some(exp), _) => {
                        let actual = if new_arg_types.len() == 1 {
                            new_arg_types[0].clone()
                        } else {
                            PResolvedType::Tuple(new_arg_types)
                        };
                        if actual != PResolvedType::Any
                            && actual != PResolvedType::Void
                            && !exp.is_assignable_from(&actual)
                        {
                            self.err(
                                format!(
                                    "machine '{interface}' expects payload {exp}, got {actual}"
                                ),
                                *span,
                            );
                        }
                    }
                    _ => {}
                }
                // Return the interface/machine type so it can be assigned to typed variables
                PResolvedType::Permission(interface.clone())
            }

            Expr::FunCall(name, args, span) => {
                let arg_types: Vec<PResolvedType> = args
                    .iter()
                    .map(|arg| self.infer_expr_type(arg, ctx, locals))
                    .collect();
                if let Some(params) = self.callee_params(name, ctx.machine.as_deref()) {
                    self.check_call_args(name, &params, &arg_types, *span);
                }

                // Check if it's a known function
                if let Some(finfo) = self.functions.get(name).cloned() {
                    finfo.ret_type.unwrap_or(PResolvedType::Void)
                } else if self.enum_elements.contains_key(name) {
                    // Enum element used as function — this is actually a function call
                    // that shadows the enum element
                    PResolvedType::Any
                } else {
                    // Unknown function — don't error here, could be machine method
                    PResolvedType::Any
                }
            }

            Expr::Neg(inner, span) => {
                let ty = self.infer_expr_type(inner, ctx, locals);
                match ty.canonicalize() {
                    PResolvedType::Int => PResolvedType::Int,
                    PResolvedType::Float => PResolvedType::Float,
                    PResolvedType::Any => PResolvedType::Any,
                    _ => {
                        self.err(format!("unary '-' requires int or float, got {ty}"), *span);
                        PResolvedType::Int
                    }
                }
            }
            Expr::Not(inner, span) => {
                let ty = self.infer_expr_type(inner, ctx, locals);
                if !matches!(ty.canonicalize(), PResolvedType::Bool | PResolvedType::Any) {
                    self.err(format!("unary '!' requires bool, got {ty}"), *span);
                }
                PResolvedType::Bool
            }

            Expr::BinOp(op, lhs, rhs, span) => {
                let lt = self.infer_expr_type(lhs, ctx, locals);
                let rt = self.infer_expr_type(rhs, ctx, locals);
                self.check_binop(*op, &lt, &rt, *span)
            }

            Expr::Cast(inner, ty, span) => {
                let inner_ty = self.infer_expr_type(inner, ctx, locals);
                let target_ty = self.resolve_type_at(ty, *span);
                // Check for invalid null casts
                if inner_ty == PResolvedType::Null
                    && matches!(
                        target_ty,
                        PResolvedType::Int
                            | PResolvedType::Bool
                            | PResolvedType::Float
                            | PResolvedType::String
                    )
                {
                    self.err(format!("cannot cast null to {target_ty}"), *span);
                }
                // Check for invalid casts between incompatible types
                let ic = inner_ty.canonicalize();
                let tc = target_ty.canonicalize();
                match (&ic, &tc) {
                    // Permission-to-Permission: only valid if same or machine-to-permission
                    (PResolvedType::Permission(a), PResolvedType::Permission(b)) if a != b => {
                        // Check if this is a valid narrowing via interface relationship
                        // For now, flag as potential error since P requires explicit checking
                        // (TransactionType test: IC1 as IC is invalid because IC1 doesn't implement IC)
                        // Simple heuristic: if both are known interfaces, check compatibility
                        let a_receives = self.interfaces.contains_key(a);
                        let b_receives = self.interfaces.contains_key(b);
                        if a_receives && b_receives {
                            // Both are interfaces — this cast requires subtype relationship
                            // which we can't fully verify, but flag it as a warning-level issue
                            self.err(format!("invalid cast from {a} to {b}: interface types are not compatible"), *span);
                        }
                    }
                    _ => {}
                }
                target_ty
            }

            Expr::Choose(arg, span) => {
                if let Some(a) = arg {
                    // Static check: choose(literal > 10000) is an error
                    if let Expr::IntLit(n, _) = a.as_ref()
                        && *n > 10000
                    {
                        self.err(
                            format!("choose argument {n} exceeds maximum of 10000"),
                            *span,
                        );
                    }
                    let ty = self.infer_expr_type(a, ctx, locals);
                    match ty.canonicalize() {
                        PResolvedType::Int => PResolvedType::Int,
                        PResolvedType::Seq(elem) => *elem,
                        PResolvedType::Set(elem) => *elem,
                        PResolvedType::Map(key, _) => *key,
                        _ => PResolvedType::Any,
                    }
                } else {
                    PResolvedType::Bool
                }
            }

            Expr::FormatString(_, args, _) => {
                for arg in args {
                    self.infer_expr_type(arg, ctx, locals);
                }
                PResolvedType::String
            }

            Expr::Paren(inner, _) => self.infer_expr_type(inner, ctx, locals),
        }
    }

    fn check_binop(
        &mut self,
        op: BinOp,
        lt: &PResolvedType,
        rt: &PResolvedType,
        span: Span,
    ) -> PResolvedType {
        let lc = lt.canonicalize();
        let rc = rt.canonicalize();

        // Any is always compatible
        if lc == PResolvedType::Any || rc == PResolvedType::Any {
            return match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                    PResolvedType::Any
                }
                _ => PResolvedType::Bool,
            };
        }

        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                if lc == PResolvedType::Int && rc == PResolvedType::Int {
                    PResolvedType::Int
                } else if lc == PResolvedType::Float && rc == PResolvedType::Float {
                    PResolvedType::Float
                } else if op == BinOp::Add
                    && lc == PResolvedType::String
                    && rc == PResolvedType::String
                {
                    PResolvedType::String
                } else {
                    self.err(
                        format!(
                            "arithmetic operator requires matching numeric types, got {lt} and {rt}"
                        ),
                        span,
                    );
                    PResolvedType::Int
                }
            }
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
                let valid = (lc.is_numeric() && rc.is_numeric() && lc == rc)
                    || (lc == PResolvedType::String && rc == PResolvedType::String);
                if !valid {
                    self.err(
                        format!("comparison requires matching numeric or string types, got {lt} and {rt}"),
                        span,
                    );
                }
                PResolvedType::Bool
            }
            BinOp::Eq | BinOp::Ne => {
                // Types must be comparable
                if !lt.is_assignable_from(rt) && !rt.is_assignable_from(lt) {
                    self.err(format!("incomparable types: {lt} and {rt}"), span);
                }
                PResolvedType::Bool
            }
            BinOp::And | BinOp::Or => {
                if lc != PResolvedType::Bool {
                    self.err(format!("logical operator requires bool, got {lt}"), span);
                }
                if rc != PResolvedType::Bool {
                    self.err(format!("logical operator requires bool, got {rt}"), span);
                }
                PResolvedType::Bool
            }
            BinOp::In => {
                // RHS must be a collection
                match rc {
                    PResolvedType::Map(_, _) | PResolvedType::Seq(_) | PResolvedType::Set(_) => {}
                    _ => {
                        self.err(
                            format!("'in' requires collection on right side, got {rt}"),
                            span,
                        );
                    }
                }
                PResolvedType::Bool
            }
        }
    }

    fn infer_lvalue_type(
        &mut self,
        lv: &LValue,
        ctx: &FnContext,
        locals: &HashMap<String, PResolvedType>,
    ) -> PResolvedType {
        match lv {
            LValue::Var(name, span) => {
                // Check if name is a local variable or field first (shadows events)
                if let Some(ty) = locals.get(name) {
                    return ty.clone();
                }
                if let Some(machine_name) = &ctx.machine
                    && let Some(machine) = self.machines.get(machine_name)
                    && let Some((_, ty)) = machine.fields.iter().find(|(n, _)| n == name)
                {
                    return ty.clone();
                }
                // Only a variable can be assigned: as in P, a global param cannot,
                // nor an event, nor a name that is not declared at all.
                if self.global_params.contains_key(name) {
                    self.err(format!("cannot modify global param '{name}'"), *span);
                } else if self.events.contains_key(name) {
                    self.err(format!("cannot assign to event '{name}'"), *span);
                } else {
                    self.err(format!("undefined variable '{name}'"), *span);
                }
                PResolvedType::Any
            }
            LValue::NamedTupleField(base, field, span) => {
                let base_ty = self.infer_lvalue_type(base, ctx, locals);
                match base_ty.canonicalize() {
                    PResolvedType::NamedTuple(fields) => {
                        if let Some((_, ty)) = fields.iter().find(|(n, _)| n == field) {
                            ty.clone()
                        } else {
                            self.err(format!("field '{field}' not found"), *span);
                            PResolvedType::Any
                        }
                    }
                    _ => PResolvedType::Any,
                }
            }
            LValue::TupleField(base, idx, _) => {
                let base_ty = self.infer_lvalue_type(base, ctx, locals);
                match base_ty.canonicalize() {
                    PResolvedType::Tuple(fields) => {
                        if *idx < fields.len() {
                            fields[*idx].clone()
                        } else {
                            PResolvedType::Any
                        }
                    }
                    _ => PResolvedType::Any,
                }
            }
            LValue::Index(base, index, _) => {
                let base_ty = self.infer_lvalue_type(base, ctx, locals);
                self.infer_expr_type(index, ctx, locals);
                match base_ty.canonicalize() {
                    PResolvedType::Seq(elem) => *elem,
                    PResolvedType::Map(_, val) => *val,
                    _ => PResolvedType::Any,
                }
            }
        }
    }

    // ---- Return path analysis ----

    fn all_paths_return(&self, stmts: &[Stmt]) -> bool {
        for stmt in stmts {
            if self.surely_returns(stmt) {
                return true;
            }
        }
        false
    }

    fn surely_returns(&self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Return { .. } => true,
            Stmt::Raise { .. } => true,
            Stmt::Goto { .. } => true,
            Stmt::Compound(stmts, _) => self.all_paths_return(stmts),
            Stmt::If {
                then_branch,
                else_branch: Some(else_b),
                ..
            } => self.surely_returns(then_branch) && self.surely_returns(else_b),
            Stmt::Assert {
                expr: Expr::BoolLit(false, _),
                ..
            } => true,
            Stmt::Receive { cases, .. } => {
                !cases.is_empty()
                    && cases
                        .iter()
                        .all(|c| self.all_paths_return(&c.handler.body.stmts))
            }
            _ => false,
        }
    }

    // ---- Phase 5: Purity propagation ----

    fn propagate_purity(&mut self, programs: &[Program]) {
        // Scan all function/handler bodies for capability-bearing statements
        for prog in programs {
            for decl in &prog.decls {
                if let TopDecl::MachineDecl(m) | TopDecl::SpecMachineDecl(m) = decl {
                    let is_spec = m.is_spec;
                    for state in &m.body.states {
                        for item in &state.items {
                            match item {
                                StateBodyItem::Exit(ee) => {
                                    if let Some(handler) = &ee.anon_handler {
                                        self.check_exit_purity(&handler.body, &m.name, &state.name);
                                    }
                                    if let Some(fn_name) = &ee.fun_name {
                                        self.check_named_exit_purity(
                                            fn_name,
                                            &m.name,
                                            &state.name,
                                            ee.span,
                                        );
                                    }
                                }
                                StateBodyItem::OnEventGotoState(on) => {
                                    if let Some(handler) = &on.with_anon_handler {
                                        self.check_exit_purity(&handler.body, &m.name, &state.name);
                                    }
                                    if let Some(fn_name) = &on.with_fun_name {
                                        self.check_named_exit_purity(
                                            fn_name,
                                            &m.name,
                                            &state.name,
                                            on.span,
                                        );
                                    }
                                }
                                _ => {}
                            }
                        }
                    }

                    // For spec machines, check all functions don't have forbidden capabilities
                    if is_spec {
                        for f in &m.body.funs {
                            if let Some(body) = &f.body {
                                self.check_spec_purity(body, &m.name, &f.name, &mut Vec::new());
                            }
                        }
                        for state in &m.body.states {
                            for item in &state.items {
                                match item {
                                    StateBodyItem::Entry(ee) => {
                                        if let Some(h) = &ee.anon_handler {
                                            self.check_spec_purity(
                                                &h.body,
                                                &m.name,
                                                &state.name,
                                                &mut Vec::new(),
                                            );
                                        }
                                    }
                                    StateBodyItem::OnEventDoAction(on) => {
                                        if let Some(h) = &on.anon_handler {
                                            self.check_spec_purity(
                                                &h.body,
                                                &m.name,
                                                &state.name,
                                                &mut Vec::new(),
                                            );
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn check_exit_purity(&mut self, body: &FunctionBody, machine: &str, state: &str) {
        for stmt in &body.stmts {
            self.check_exit_stmt(stmt, machine, state);
        }
    }

    fn check_exit_stmt(&mut self, stmt: &Stmt, machine: &str, state: &str) {
        match stmt {
            Stmt::Raise { span, .. } => {
                self.err(
                    format!("cannot raise event in exit/transition handler of state '{state}' in machine '{machine}'"),
                    *span,
                );
            }
            Stmt::Goto { span, .. } => {
                self.err(
                    format!("cannot use goto in exit/transition handler of state '{state}' in machine '{machine}'"),
                    *span,
                );
            }
            Stmt::Receive { .. } => {
                // receive IS allowed in exit handlers (unlike raise/goto)
            }
            Stmt::Compound(stmts, _) => {
                for s in stmts {
                    self.check_exit_stmt(s, machine, state);
                }
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.check_exit_stmt(then_branch, machine, state);
                if let Some(eb) = else_branch {
                    self.check_exit_stmt(eb, machine, state);
                }
            }
            Stmt::While { body, .. } | Stmt::Foreach { body, .. } => {
                self.check_exit_stmt(body, machine, state);
            }
            _ => {}
        }
    }

    fn check_named_exit_purity(&mut self, fn_name: &str, machine: &str, state: &str, span: Span) {
        // Check if the named function contains forbidden operations
        let Some(finfo) = self.functions.get(fn_name) else {
            return;
        };
        let (can_raise, can_change_state) = (finfo.can_raise, finfo.can_change_state);
        if can_raise {
            self.err(
                format!("exit/transition function '{fn_name}' in machine '{machine}' state '{state}' cannot raise events"),
                span,
            );
        }
        if can_change_state {
            self.err(
                format!("exit/transition function '{fn_name}' in machine '{machine}' state '{state}' cannot change state"),
                span,
            );
        }
    }

    fn check_spec_purity(
        &mut self,
        body: &FunctionBody,
        machine: &str,
        context: &str,
        calls: &mut Vec<String>,
    ) {
        for stmt in &body.stmts {
            self.check_spec_stmt(stmt, machine, context, calls);
        }
    }

    /// `calls` is the chain of global functions through which `stmt` is reached.
    /// Phase 4 already reports a send, new, announce or receive written in the
    /// monitor itself (exit handlers included), so this pass reports one only
    /// when it is reached through a call, since Phase 4 checks a global function
    /// as an ordinary one. A function already in the chain is not entered again,
    /// so recursion ends.
    fn check_spec_stmt(
        &mut self,
        stmt: &Stmt,
        machine: &str,
        context: &str,
        calls: &mut Vec<String>,
    ) {
        match stmt {
            Stmt::Send { span, .. } if !calls.is_empty() => {
                self.err(
                    format!("spec machine '{machine}' cannot send events (in {context})"),
                    *span,
                );
            }
            Stmt::CtorStmt { span, .. } if !calls.is_empty() => {
                self.err(
                    format!("spec machine '{machine}' cannot create machines (in {context})"),
                    *span,
                );
            }
            Stmt::Announce { span, .. } if !calls.is_empty() => {
                self.err(
                    format!("spec machine '{machine}' cannot announce events (in {context})"),
                    *span,
                );
            }
            Stmt::Receive { span, .. } if !calls.is_empty() => {
                self.err(
                    format!("spec machine '{machine}' cannot use receive (in {context})"),
                    *span,
                );
            }
            Stmt::Compound(stmts, _) => {
                for s in stmts {
                    self.check_spec_stmt(s, machine, context, calls);
                }
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
                span,
            } => {
                // Check for nondeterminism ($) in spec monitors
                if self.expr_contains_nondet(cond) {
                    self.err(
                        format!(
                            "spec machine '{machine}' cannot use nondeterminism (in {context})"
                        ),
                        *span,
                    );
                }
                self.check_spec_stmt(then_branch, machine, context, calls);
                if let Some(eb) = else_branch {
                    self.check_spec_stmt(eb, machine, context, calls);
                }
            }
            Stmt::While { body, .. } | Stmt::Foreach { body, .. } => {
                self.check_spec_stmt(body, machine, context, calls);
            }
            Stmt::FunCall { name, .. } if !calls.contains(name) => {
                // Check if the called function contains forbidden operations
                if let Some(fun) = self.global_funs_ast.get(name).cloned()
                    && let Some(body) = &fun.body
                {
                    calls.push(name.clone());
                    let context = format!("function '{name}' called from {context}");
                    self.check_spec_purity(body, machine, &context, calls);
                    calls.pop();
                }
            }
            _ => {}
        }
    }

    fn expr_contains_nondet(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Nondet(_) => true,
            Expr::Choose(_, _) => true,
            Expr::Paren(inner, _) | Expr::Neg(inner, _) | Expr::Not(inner, _) => {
                self.expr_contains_nondet(inner)
            }
            Expr::BinOp(_, l, r, _) => self.expr_contains_nondet(l) || self.expr_contains_nondet(r),
            _ => false,
        }
    }
}

/// Whether an argument of type `actual` can be judged against a parameter of
/// type `expected`: not when either mentions a name left unresolved
/// (`Foreign`), nor when the argument's type is unknown here, `Any` (which
/// also marks an expression that already failed to check, as P skips its error
/// type) or `Void`. That way one mistake is reported once.
fn can_check_argument(expected: &PResolvedType, actual: &PResolvedType) -> bool {
    !mentions(expected, &|t| matches!(t, PResolvedType::Foreign(_)))
        && !mentions(actual, &|t| {
            matches!(
                t,
                PResolvedType::Any | PResolvedType::Void | PResolvedType::Foreign(_)
            )
        })
}

/// The type names `ty` mentions, each once, in order.
fn named_types(ty: &PType, names: &mut Vec<String>) {
    match ty {
        PType::Named(name) => {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        PType::Seq(inner) | PType::Set(inner) => named_types(inner, names),
        PType::Map(key, value) => {
            named_types(key, names);
            named_types(value, names);
        }
        PType::Tuple(types) => types.iter().for_each(|t| named_types(t, names)),
        PType::NamedTuple(fields) => fields.iter().for_each(|(_, t)| named_types(t, names)),
        _ => {}
    }
}

/// Whether `ty`, or a type inside it, satisfies `pred`.
fn mentions(ty: &PResolvedType, pred: &dyn Fn(&PResolvedType) -> bool) -> bool {
    pred(ty)
        || match ty {
            PResolvedType::Seq(t) | PResolvedType::Set(t) | PResolvedType::TypeDef(_, t) => {
                mentions(t, pred)
            }
            PResolvedType::Map(k, v) => mentions(k, pred) || mentions(v, pred),
            PResolvedType::Tuple(ts) => ts.iter().any(|t| mentions(t, pred)),
            PResolvedType::NamedTuple(fields) => fields.iter().any(|(_, t)| mentions(t, pred)),
            _ => false,
        }
}

// FnContext is defined inside impl but let's keep it as a standalone struct
struct FnContext {
    machine: Option<String>,
    is_spec: bool,
    fn_name: String,
    ret_type: Option<PResolvedType>,
    in_loop: bool,
    is_entry: bool,
    is_exit: bool,
    is_handler: bool,
}
