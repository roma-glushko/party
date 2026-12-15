# Party

**P** l**A**nguage in **R**us**T** — a formal verification toolchain for distributed systems.

Party is a from-scratch Rust implementation of the [P language](https://p-org.github.io/P/) compiler and model checker. 
P lets you model distributed systems as communicating state machines and automatically verify safety and liveness properties.

## Quick start

```bash
cargo install --path .

# Check for errors
party lint myproject/

# Format source files
party format myproject/

# Verify correctness
party verify myproject/ -t TestSafety
```

Hello world example:

```p
event Ping: machine;
event Pong;

machine Pinger {
  start state Init {
    entry (ponger: machine) {
      send ponger, Ping, this;
    }

    on Pong do {
      print "Pinger received Pong!";
    }
  }
}

machine Ponger {
  start state Wait {
    on Ping do (pinger: machine) {
      print "Ponger received Ping!";
      send pinger, Pong;
    }
  }
}

machine Main {
  start state Start {
    entry {
      new Pinger(new Ponger());
    }
  }
}
```

## What it does

Party takes `.p` files describing state machines and specifications, then explores interleavings of the machines and their nondeterministic choices to find bugs:

```
$ party verify examples/raft -t TestRaft --seed 8
.. Checking test case: TestRaft
Starting model checking ...
  Strategy: Hybrid, iterations per test case: 200, max steps: 3000, seed: 8
... Model checking completed in 0.07s (101 runs)
... Found a bug.
Test case: TestRaft
Error: Assertion failed: Safety violation: two leaders in term 41

=== Counterexample Trace (last 30 of 1096 steps) ===
  ... (1066 earlier steps omitted)
  ...
  <1093> RaftNode#2(CandidateState) dequeue eVoteResponse
  <1094> RaftNode#2(CandidateState) -> LeaderState
  <1095> RaftNode#2(LeaderState) send eAppendEntries -> RaftNode#3
  <1096> SingleLeaderPerTerm#0(Monitoring) ERROR Assertion failed: Safety violation: two leaders in term 41
=== End Trace ===
Schedule saved to: examples/raft/TestRaft.prun
Replay with: party verify examples/raft --replay examples/raft/TestRaft.prun
```

When a bug is found, the schedule is saved to a `.prun` file for deterministic replay.

### Why the Raft example finds two leaders

Correct Raft never elects two leaders in one term. The violation comes from the model: in `examples/raft/raft.p`, a candidate counts every vote it is granted, including votes from an earlier election of its own:

1. Node A runs for term 42, and node B grants it a vote.
2. A's election timer fires before the vote arrives, so A runs again, for term 43.
3. Node C also runs for term 43 and wins with B's vote for that term.
4. B's vote for term 42 reaches A, which counts it toward term 43 and becomes a second leader.

Raft prevents this by ignoring vote responses from older terms. With this check at the start of the `eVoteResponse` handler of `CandidateState`, Party finds no bug in 2,000 runs of each strategy:

```p
on eVoteResponse do (payload: (term: int, granted: bool)) {
  if (payload.term < currentTerm) {
    return; // a vote from an earlier election
  }
  ...
}
```

## Commands

```
party lint <path>                    Parse and type-check .p files
party format <path> [--check]        Auto-format .p files (--check for CI)
party format <path> --diff           Show the changes format would make
party verify <path> [options]        Run model checking
party verify <path> --replay f.prun  Replay a saved schedule
```

`<path>` is a `.p` file, a P project, or a directory of `.p` files. A P project is a `.pproj` file, or a directory that holds one. Its `.p` files are those the `.pproj` lists, and they can be in other directories: `party format` formats those too, and names the `.pproj` it read. In a directory without a `.pproj`, Party takes the `.p` files in it and in the directories directly inside it, such as `PSrc/`, `PSpec/` and `PTst/`, as P does.

`party format` leaves files that use PVerifier syntax (proofs, invariants, `pure` functions, contracts) unchanged and reports an error, since it cannot print that syntax yet.

### Verify options

| Option | Default | Meaning |
|---|---|---|
| `-t, --testcase <name>` | | The test to check. Required when the program declares several. The name of a parametric test checks all its instances. |
| `-i, --iterations <n>` | 200 | Runs per test case |
| `-s, --max-steps <n>` | 3000 | Scheduling steps per run |
| `--strategy <name>` | `hybrid` | How runs choose interleavings: `hybrid`, `random`, `dfs` or `pct` |
| `--priority-changes <n>` | 3 | Priority changes per run of the `pct` strategy |
| `--seed <n>` | random | Seed for the random choices. A check with the same seed and options makes the same runs, so a clean check can be repeated. `verify` prints the seed it used. |
| `--coverage` | | List how many runs reached each state and event handler |
| `--replay <file>` | | Replay a saved `.prun` schedule |

A liveness bug is reported when a monitor stays in a hot state for more than half of `-s` steps. Upstream P allows up to 100,000 steps in the runs that check liveness, so a model that needs many steps to make progress can be reported as stuck when it is only slow. Before trusting a liveness report, check whether it persists with a larger `-s`.

### Strategies

- **`hybrid`** (default): half of the runs explore schedules depth-first, a phase that ends early once every schedule has been explored. The other half are random.
- **`random`**: random choices. Every other run lets each handler finish before another machine moves, and some runs give every `$` the same answer.
- **`dfs`**: depth-first exploration only.
- **`pct`**: probabilistic concurrency testing, like upstream P's `--sch-pct`. Machines run in priority order, and the priorities change a few times per run. PCT finds bugs that need one machine to stall while others make progress, such as a slow leader during a failover. In a test whose bug needs one machine to stall for 50 steps, `pct` found the bug in 17 of 20 checks of 100 runs, while `hybrid` and `random` found it in none.

`dfs` and `pct` runs are not fair: a machine can wait for as long as others keep running. So these strategies report a hot monitor only when the program stops while the monitor is hot. Check liveness with `hybrid` or `random`.

When depth-first exploration runs every schedule of a test case to its end, with no run stopped early, `verify` says so after a clean check:

```
... Found 0 bugs.
... DFS explored all 923 schedules of TestCrossing.
... In these schedules, a handler paused at a send, new or receive goes on only after the handlers that ran meanwhile have finished. Upstream P also runs schedules that switch between unfinished handlers.
```

No schedule that Party can run then has a bug. That does not yet prove the test has none. In `TestCrossing`, two machines each send two events to a third machine from one handler, and only upstream P can deliver them alternately: a1, b1, a2, b2. Party cannot reach a bug that needs such an order. The same limit makes some runs stop in a `receive` (see [Runs that end early](#runs-that-end-early)).

### Coverage

A clean check says nothing about states that no run reached. After a clean check, `verify` counts the states and event handlers of the test's machines and monitors that some run reached, and names those that no run reached. Here is the output for the `tcSingleClientNoFailure` test of upstream P's two-phase commit tutorial:

```
... Found 0 bugs.
... Coverage: entered 12 of 14 states and ran 13 of 16 event handlers.
... No run reached:
  Coordinator: on eReadTransReq in state WaitForPrepareResponses
  Participant: on eShutDown in state WaitForRequests
  FailureInjector: state Init
  FailureInjector: state FailOneNode
```

The test never creates its failure injector, so it checks nothing about failures. `--coverage` lists every state and event handler with the number of runs that reached it.

### Runs that end early

A run that stops before the program finishes is checked only up to where it stopped. After a clean check, `verify` says how many runs stopped early, and why:

- **At the step limit.** A run stops after `-s` steps. A program that never finishes, such as one whose timers keep firing, stops there in every run. A bug that needs more steps needs a larger `-s`.
- **In a receive.** At a `send` or `new`, Party may pause the machine and run other machines first, but it runs each of those handlers to its end before the paused machine goes on. When one of them waits in a `receive`, and the only machines that could run are paused in the middle of their own handlers, Party cannot go on and ends the run. Upstream P would let a paused machine continue.

```
... Found 0 bugs.
... 10 of 62 runs stopped in a receive that Party cannot continue (a limit of Party, not a deadlock). Waiting for the event in a state that handles it, instead of in a 'receive', avoids this.
```

Clients that call a server with a `send` followed by a `receive` stall this way. A client that waits for the reply in a state does not:

```p
state WaitForReply {
  on eReply goto Ready;
}
```

## Examples

[`examples/`](examples) holds P models of classic distributed algorithms, each with its correctness properties written as specs:

| Example | Algorithm | What `party verify` checks |
|---|---|---|
| [`two-phase-commit`](examples/two-phase-commit) | Two-Phase Commit | A transaction commits only if every participant voted Yes; every transaction gets an outcome |
| [`paxos`](examples/paxos) | Single-decree Paxos | At most one value is ever chosen, despite competing proposers and lost messages |
| [`ring-leader-election`](examples/ring-leader-election) | Chang–Roberts leader election | Every node learns the same leader: the node with the highest id |
| [`ricart-agrawala`](examples/ricart-agrawala) | Ricart–Agrawala mutual exclusion | At most one node is in the critical section; every request is granted |
| [`chandy-lamport`](examples/chandy-lamport) | Chandy–Lamport snapshot | A snapshot taken during transfers accounts for exactly the bank's money |
| [`alternating-bit`](examples/alternating-bit) | Alternating Bit Protocol | Every message is delivered once, in order, over a link that loses and duplicates |
| [`byzantine-generals`](examples/byzantine-generals) | Byzantine Generals, OM(1) | Loyal lieutenants agree, and obey a loyal commander, despite one traitor |
| [`elevator`](examples/elevator) | Elevator controller | Doors never open while moving; the elevator always arrives |
| [`raft`](examples/raft) | Raft leader election | One leader per term (currently reports the counterexample shown above) |

Run one with `party verify examples/paxos`, or every passing example with `make verify-examples`.
Except for `elevator` and `raft`, each example's header ends with "Try breaking it": one-line changes that reintroduce a classic bug, so you can watch the checker find it.

## Features

- **Catch bugs before production** — Finds race conditions, deadlocks, and protocol violations that tests miss
- **See exactly what went wrong** — Counterexample traces show the step-by-step interleaving that triggered the bug
- **Reproduce any bug on demand** — Schedules are saved to `.prun` files for deterministic replay, every time
- **Know what a clean check covered** — Coverage reports name the states and event handlers that no run reached
- **Fast feedback loop** — Lint catches type errors and spec violations instantly, before model checking
- **Clean code, enforced** — Auto-formatter with `--check` mode for CI, consistent style across your team
- **Safety and liveness** — Verify both "bad things never happen" and "good things eventually happen"

## Development

```bash
make help       # Show all targets
make lint       # Format check + clippy + P lint
make test       # Run all test suites
make build      # Debug build
make release    # Optimized build
make change     # Record a change for the next release's notes
```

[RELEASE.md](RELEASE.md) says how changes reach [CHANGELOG.md](CHANGELOG.md) and how releases are made.

## License

Same as the [P project](https://github.com/p-org/P) — MIT.
