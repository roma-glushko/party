# Changelog

Party's notable changes, version by version. Each release's notes are also on its GitHub release,
with its binaries. [RELEASE.md](RELEASE.md) says how a change gets here.

## v0.1.0 - 2026-12-15

Party's first release. Party is a Rust implementation of the [P language](https://p-org.github.io/P/) compiler and model checker: `party lint` checks P programs for errors, `party format` formats them, and `party verify` model-checks them for concurrency bugs.

Until now, Party could only be built from source, so each "Before" below describes Party built from an earlier commit. [Installing a release](https://github.com/roma-glushko/party/blob/main/RELEASE.md#installing-a-release) says which archive to download for your platform.

### Added

* `party lint` and `party verify` accept a P project, given its folder or its `.pproj` file, and load the files it lists: those under `<InputFiles>`, with folders searched recursively, and those of the projects named by `<IncludeProject>`. Before, Party read only the `.p` files directly in the given folder, so a project with the usual PSrc, PSpec and PTst layout failed with "No .p files found".
* `party verify` checks each instance of a parametric test on its own, with the parameter values that instance assigns, and names instances as upstream P does, such as `Test___g1_1__g2_neg3`. `-t` takes an instance name, or the test's name to check all its instances. Before, only test declarations were listed and checked.
* `party lint` and `party verify` accept a single `.p` file. Before, they reported that no `.p` files were found.
* `party format` formats the files of a P project: given a `.pproj` file, or a directory that contains one, it formats the files the project lists. Before, it formatted only the `.p` files directly inside the given directory, so it found none in upstream P projects, which keep their files in `PSrc`, `PSpec` and `PTst`.
* `party verify --strategy pct` explores schedules with probabilistic concurrency testing, like upstream P's `--sch-pct`. Machines run in priority order, and the priorities change a few times per run (`--priority-changes`, 3 by default). It finds bugs that need one machine to stall while others make progress, such as a slow leader during a failover.
* After a check that finds no bug, `party verify` reports how many of the test's states and event handlers some run reached, and names those that no run reached. `--coverage` lists every state and event handler with the number of runs that reached it.

### Changed

* A typedef that refers to itself, directly or through other typedefs, is an error, as in P. Before, Party accepted it.
* Party checks each event's payload against what receives it, as P does: the function an `on E do f` runs, the entry of the state an `on E goto S` enters, and the function a `with f` names. A receiver that takes a parameter cannot handle an event without a payload. Before, Party accepted these mismatches.
* Assigning to a name that is not a declared variable, or to a global param, is an error, as in P. Before, Party accepted such an assignment.
* The condition of an `if` or `while` statement must be a `bool`, as in P, and Party reports one that is not at the condition. A typedef of `bool` counts as a `bool`. Before, Party accepted any condition.
* A type that names no declaration, such as a misspelled typedef, is an error, as in P: "could not find enum, typedef, event set, machine, or interface 'X'". Before, Party accepted it as a foreign type.
* `party verify` can now run another machine before every `send` and `new`, as upstream P does, so it finds bugs in which a machine acts in the middle of another machine's handler. Before, most runs let each handler finish before another machine moved.
* A liveness bug is now reported when a monitor stays in a hot state for more than half of a run's `-s` steps, or when the program stops while a monitor is hot. Before, 100 steps in a hot state counted as a liveness bug, so models that need longer to make progress were reported as stuck.
* `party verify` saves a bug's schedule as `<test>.prun` in the project directory, and `--replay` replays it against the test it was recorded for. Before, the schedule was saved as `<project>.prun` next to the project directory.
* Schedule files saved by earlier versions of Party can no longer be replayed. Run `party verify` again to save a new one.

### Fixed

* Party no longer crashes on a `.p` file that is not valid UTF-8. It skips hidden files, such as the `._name.p` files macOS creates, as P does. In other files, invalid bytes are read as replacement characters, as P reads them, so a comment may contain them but code may not.
* Compile errors name the file they are in, as `file:line:col: message`. Before, an error in any file but the first pointed to a line and column in the wrong place, and errors about machines and states had no location at all.
* Compile errors come in the same order on every run. Before, the type errors of the same program came in a different order from one run to the next.
* A type may name a typedef, machine or interface declared after it or in another file, as in P. Before, this caused false errors such as "cannot assign tWithDrawReq to tWithDrawReq", which kept P's tutorial projects from compiling.
* A state whose entry is a named function that takes a parameter is accepted when a `goto` statement brings the payload, as in P. Before, Party rejected it with "entry function 'f' expects parameter but no transitions to state 'S' carry payloads".
* A typedef of `bool` or `int` is accepted where P requires a `bool` or an `int`: in `assert`, `assume` and `!`, and as a sequence index. Before, Party rejected it, with errors such as "assert condition must be bool".
* Party no longer panics with "failed printing to stdout: Broken pipe" when its output goes to a command that stops reading early, such as `party lint . | head`. It now stops quietly, as other command-line tools do.
* `party verify` now uses its `-i`, `-s` and `--strategy` options. `--strategy` takes `hybrid` (the default), `random`, `dfs` or `pct`. Before, the options were printed but ignored: every check made 100 depth-first and 100 random runs of at most 3,000 steps.
* `party verify -t <test>` now runs the named test: its main machine, with only the monitors the test asserts. An unknown test name is an error that lists the tests. Before, `-t` changed only the name printed, and every check ran the same machine.
* Replaying a schedule with `--replay` now reproduces bugs that depend on `choose`. Before, schedules did not record what `choose` returned, so a replay could miss the bug.
* When a state defers an event, the events queued after it are now handled. Before, the event right after a deferred one was dropped.
* A spec monitor now observes each sent event once. Before, it observed every sent event twice.
* An event raised in a handler function, as in `on E do Handle;`, is now handled. Before, it was ignored.
* A `goto` in a state's entry function, as in `entry Setup;`, now changes state. Before, it was ignored.
* A `receive` now waits for one of its events, and `party verify` reports a deadlock when no machine can run to send one. Before, the machine went on past the `receive`.
* `party verify` now reports integer division by zero as a bug. Before, the run went on.
* Casting a `float` value to `float` now keeps its value. Before, the cast changed it.
* Loops now run to their end. A `while` loop that runs 1,000,000 times in a row without sending, creating a machine or making a choice is reported as an infinite loop. Before, a loop silently stopped after 100,000 iterations.
* Removing a key that a map does not contain now leaves the map unchanged, as in P. Before, `party verify` reported it as a bug ("key not found in map").
* `party lint` now rejects an exit handler or transition function (`on E goto S with F`) that raises an event or changes state, including through the functions it calls, as P does. Before, only a `raise` or `goto` written in the handler itself was caught, and it was reported twice.
* `party lint` now rejects nondeterministic choices (`$`, `$$` and `choose`) in spec monitors, including in the functions they call, as P does. Before, they were accepted.
* `party lint` now checks the parameters of parametric tests: each must be a declared global `param`, assigned once, with values of its type. A `(N wise)` coverage cannot exceed the number of parameters, and an `assume` condition must be a `bool`. Before, these mistakes were accepted.
* `party format` keeps the parameters, `assume` condition and `(N wise)` coverage of parametric tests. Before, it dropped them.
* `party format` keeps `refines` in refinement test declarations. Before, it dropped it, which turned the test into a plain one.
* `party format` keeps comments where they were written. Before, it moved trailing comments onto one line after the first declaration, and dropped comments before a closing brace.
* `party format` keeps the `creates` clause of foreign function declarations. Before, it dropped it.
* `party format` leaves files that use PVerifier syntax (proofs, invariants, `pure` functions and contracts) unchanged, and reports an error. Before, it replaced that syntax with `type _pverifier;`.
