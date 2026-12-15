//! Which states and event handlers the runs of a check reached. A clean
//! check says nothing about a protocol step no run got to, so `verify`
//! reports what stayed unreached.

use indexmap::IndexMap;

use crate::compiler::ast::StateBodyItem;

use super::program::ProgramIndex;
use super::testcase::TestCase;

/// For every state and event handler of the machines and monitors under
/// test, the number of runs that entered the state or ran the handler.
///
/// Event handlers are the `on E do` and `on E goto` declarations of states.
/// `receive` cases, `ignore` and `defer` are not counted.
#[derive(Debug, Clone, Default)]
pub struct Coverage {
    /// In declaration order, so that reports follow the source.
    runs: IndexMap<Site, usize>,
}

/// A state, or the handler of an event in a state.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Site {
    machine: String,
    state: String,
    event: Option<String>,
}

impl Site {
    fn new(machine: &str, state: &str, event: Option<&str>) -> Self {
        Site {
            machine: machine.to_string(),
            state: state.to_string(),
            event: event.map(str::to_string),
        }
    }
}

impl Coverage {
    /// Adds the states and handlers of the machines and monitors of `case`,
    /// so that those no run reaches show up with a count of zero.
    pub(crate) fn declare(&mut self, index: &ProgramIndex, case: &TestCase) {
        let tested = index
            .machines
            .values()
            .filter(|m| case.machines.contains(&m.name) || case.monitors.contains(&m.name));
        for machine in tested {
            for state in &machine.body.states {
                self.runs
                    .entry(Site::new(&machine.name, &state.name, None))
                    .or_default();
                for item in &state.items {
                    let events = match item {
                        StateBodyItem::OnEventDoAction(on) => &on.events,
                        StateBodyItem::OnEventGotoState(on) => &on.events,
                        _ => continue,
                    };
                    for event in events {
                        self.runs
                            .entry(Site::new(&machine.name, &state.name, Some(event)))
                            .or_default();
                    }
                }
            }
        }
    }

    /// Records that the run entered `state` of `machine`.
    pub(crate) fn enter(&mut self, machine: &str, state: &str) {
        self.reach(Site::new(machine, state, None));
    }

    /// Records that the run handled `event` in `state` of `machine`.
    pub(crate) fn handle(&mut self, machine: &str, state: &str, event: &str) {
        self.reach(Site::new(machine, state, Some(event)));
    }

    /// A run counts once, however often it gets to a site.
    fn reach(&mut self, site: Site) {
        self.runs.insert(site, 1);
    }

    /// Counts the declared states and handlers that `run` reached.
    pub(crate) fn add_run(&mut self, run: &Coverage) {
        for (site, reached) in &run.runs {
            // Only the test's machines are declared; a run creating others
            // anyway is outside of what the test covers.
            if let Some(runs) = self.runs.get_mut(site) {
                *runs += reached;
            }
        }
    }

    /// Runs that entered `state` of `machine`.
    pub fn entered(&self, machine: &str, state: &str) -> usize {
        self.count(&Site::new(machine, state, None))
    }

    /// Runs that handled `event` in `state` of `machine`.
    pub fn handled(&self, machine: &str, state: &str, event: &str) -> usize {
        self.count(&Site::new(machine, state, Some(event)))
    }

    fn count(&self, site: &Site) -> usize {
        self.runs.get(site).copied().unwrap_or(0)
    }

    /// How many of the states and handlers some run reached.
    pub fn summary(&self) -> String {
        let tally = |handlers: bool| {
            let runs: Vec<usize> = self
                .runs
                .iter()
                .filter(|(site, _)| site.event.is_some() == handlers)
                .map(|(_, &runs)| runs)
                .collect();
            (runs.iter().filter(|&&r| r > 0).count(), runs.len())
        };
        let (states_reached, states) = tally(false);
        let (handlers_reached, handlers) = tally(true);
        format!(
            "entered {states_reached} of {states} states and ran {handlers_reached} of {handlers} event handlers"
        )
    }

    /// What no run reached, one line each. The handlers of a state no run
    /// entered are left out: the state already tells.
    pub fn unreached(&self) -> Vec<String> {
        self.runs
            .iter()
            .filter(|(_, runs)| **runs == 0)
            .filter_map(|(site, _)| match &site.event {
                None => Some(format!("{}: state {}", site.machine, site.state)),
                Some(event) => (self.entered(&site.machine, &site.state) > 0)
                    .then(|| format!("{}: on {event} in state {}", site.machine, site.state)),
            })
            .collect()
    }

    /// Every state and handler with the number of runs that reached it,
    /// grouped by machine.
    pub fn report(&self) -> String {
        let width = self
            .runs
            .values()
            .max()
            .map_or(1, |max| max.to_string().len());
        let mut report = String::new();
        let mut machine = None;
        for (site, runs) in &self.runs {
            if machine != Some(&site.machine) {
                machine = Some(&site.machine);
                report.push_str(&site.machine);
                report.push('\n');
            }
            let line = match &site.event {
                None => format!("state {}", site.state),
                Some(event) => format!("  on {event}"),
            };
            report.push_str(&format!("  {runs:>width$}  {line}\n"));
        }
        report
    }
}
