//! Sources of the nondeterministic choices a run makes: which machine runs
//! next, `$`/`$$` booleans and `choose` indices.
//!
//! Every choice point with more than one option goes through a `Chooser`, so a
//! run is fully determined by the sequence of choices it made. That sequence is
//! what DFS enumerates and what a `.prun` file replays.

use rand::RngExt;
use rand::rngs::ThreadRng;

use super::trace::Choice;

/// Exhaustive depth-first enumeration of choice sequences.
///
/// The stack holds, for every choice point on the current path, how many
/// options it had and which one this path takes. A new iteration replays the
/// stack as a prefix and takes the first option at every choice point beyond
/// it; `prepare_for_next_iteration` then advances the deepest choice point that
/// still has untried options.
#[derive(Debug, Clone)]
pub struct DfsScheduler {
    stack: Vec<Frame>,
    /// Index of the next choice point in the current iteration.
    pos: usize,
    max_depth: usize,
    /// Set when a path went deeper than `max_depth`; the subtrees below were
    /// then only sampled, so the search cannot claim to be complete.
    truncated: bool,
}

#[derive(Debug, Clone, Copy)]
struct Frame {
    options: usize,
    chosen: usize,
}

impl DfsScheduler {
    pub fn new(max_depth: usize) -> Self {
        Self {
            stack: Vec::new(),
            pos: 0,
            max_depth,
            truncated: false,
        }
    }

    /// Index of the option to take at the next choice point (`options >= 2`).
    pub fn next(&mut self, options: usize) -> usize {
        let chosen = if let Some(frame) = self.stack.get_mut(self.pos) {
            // Runs are deterministic given their choices, so a replayed prefix
            // meets the same option counts; clamp defensively all the same.
            frame.options = options;
            frame.chosen = frame.chosen.min(options - 1);
            frame.chosen
        } else if self.stack.len() < self.max_depth {
            self.stack.push(Frame { options, chosen: 0 });
            0
        } else {
            self.truncated = true;
            0
        };
        self.pos += 1;
        chosen
    }

    /// Marks the current path as cut short (for example by the step limit),
    /// so that what lies beyond it was not explored.
    pub fn mark_truncated(&mut self) {
        self.truncated = true;
    }

    /// Moves to the next unexplored path. Returns false once every path has
    /// been explored.
    pub fn prepare_for_next_iteration(&mut self) -> bool {
        // Frames past the point this iteration reached belong to another path.
        self.stack.truncate(self.pos);
        self.pos = 0;
        while let Some(frame) = self.stack.last_mut() {
            if frame.chosen + 1 < frame.options {
                frame.chosen += 1;
                return true;
            }
            self.stack.pop();
        }
        false
    }

    /// Whether the paths enumerated so far were explored to their ends.
    pub fn is_complete(&self) -> bool {
        !self.truncated
    }
}

/// Replays a recorded choice sequence.
#[derive(Debug, Clone)]
pub struct Replay {
    choices: Vec<Choice>,
    pos: usize,
    /// Set when the run asked for a choice the recording does not match.
    pub diverged: bool,
}

impl Replay {
    pub fn new(choices: Vec<Choice>) -> Self {
        Self {
            choices,
            pos: 0,
            diverged: false,
        }
    }

    fn next(&mut self) -> Option<Choice> {
        let choice = self.choices.get(self.pos).copied();
        self.pos += 1;
        choice
    }
}

/// Where a run's choices come from.
pub enum Chooser {
    /// Uniformly random choices. `bias` fixes every unfair boolean (`$`) to one
    /// value, which reaches bugs that need the same answer many times in a row.
    Random {
        rng: ThreadRng,
        bias: Option<bool>,
    },
    Dfs(DfsScheduler),
    Replay(Replay),
}

impl Chooser {
    pub fn random(bias: Option<bool>) -> Self {
        Chooser::Random {
            rng: rand::rng(),
            bias,
        }
    }

    /// Picks one of `options` (machine ids, at least two).
    pub fn machine(&mut self, options: &[usize]) -> usize {
        match self {
            Chooser::Random { rng, .. } => options[rng.random_range(0..options.len())],
            Chooser::Dfs(dfs) => options[dfs.next(options.len())],
            Chooser::Replay(replay) => match replay.next() {
                Some(Choice::Machine(id)) if options.contains(&id) => id,
                _ => {
                    replay.diverged = true;
                    options[0]
                }
            },
        }
    }

    /// A nondeterministic boolean; `fair` for `$$`, which ignores the bias.
    pub fn boolean(&mut self, fair: bool) -> bool {
        match self {
            Chooser::Random { rng, bias } => match bias {
                Some(b) if !fair => *b,
                _ => rng.random_bool(0.5),
            },
            Chooser::Dfs(dfs) => dfs.next(2) == 1,
            Chooser::Replay(replay) => match replay.next() {
                Some(Choice::Bool(b)) => b,
                _ => {
                    replay.diverged = true;
                    false
                }
            },
        }
    }

    /// An index in `0..n` (`n >= 2`).
    pub fn index(&mut self, n: usize) -> usize {
        match self {
            Chooser::Random { rng, .. } => rng.random_range(0..n),
            Chooser::Dfs(dfs) => dfs.next(n),
            Chooser::Replay(replay) => match replay.next() {
                Some(Choice::Int(i)) if i < n => i,
                _ => {
                    replay.diverged = true;
                    0
                }
            },
        }
    }

    /// Whether machines are scheduled fairly, so that a monitor staying hot
    /// for long is a liveness bug rather than an artifact of the exploration:
    /// DFS keeps starving the same machines. Biased runs are fair, since P lets
    /// an unfair `$` give the same answer forever.
    pub fn is_fair(&self) -> bool {
        matches!(self, Chooser::Random { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Enumerates every path of a tree whose shape depends on earlier choices:
    /// a choice between 2 options, then 3 if the first was 1, else 2.
    #[test]
    fn dfs_visits_every_path_exactly_once() {
        let mut dfs = DfsScheduler::new(100);
        let mut seen = HashSet::new();
        loop {
            let a = dfs.next(2);
            let b = dfs.next(if a == 1 { 3 } else { 2 });
            let c = dfs.next(2);
            assert!(seen.insert((a, b, c)), "path {a},{b},{c} visited twice");
            if !dfs.prepare_for_next_iteration() {
                break;
            }
        }
        assert_eq!(seen.len(), 2 * 2 + 3 * 2);
        assert!(dfs.is_complete());
    }

    #[test]
    fn dfs_reports_truncated_search() {
        let mut dfs = DfsScheduler::new(1);
        dfs.next(2);
        dfs.next(2);
        assert!(!dfs.is_complete());
    }
}
