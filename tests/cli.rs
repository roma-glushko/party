//! The `party` command as a process, as a shell runs it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Runs `party verify` with `args` on a project of one file, `source`, kept
/// in a directory named `name`. Returns what Party printed to stdout.
fn verify(name: &str, source: &str, args: &[&str]) -> String {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir); // what an earlier run left, if anything
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("test.p"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_party"))
        .arg("verify")
        .arg(&dir)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap()
}

/// A fresh directory `name` holding `files`, as (path, text) pairs.
fn scratch(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir); // what an earlier run left, if anything
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

/// Runs `party format` on `path` with `args`.
fn format(path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_party"))
        .arg("format")
        .arg(path)
        .args(args)
        .output()
        .unwrap()
}

const UNFORMATTED: &str = "event   eDone ;\nmachine Main { start state S { } }\n";

#[test]
fn format_diff_shows_the_changes_and_makes_none() {
    let dir = scratch("format-diff", &[("main.p", UNFORMATTED)]);
    let file = dir.join("main.p");
    let output = format(&dir, &["--diff"]);
    let stdout = String::from_utf8(output.stdout).unwrap();
    let name = file.display();
    assert!(
        stdout.starts_with(&format!("--- {name}\n+++ {name}\n@@ ")),
        "{stdout}"
    );
    assert!(stdout.contains("\n-event   eDone ;\n"), "{stdout}");
    assert!(stdout.contains("\n+event eDone;\n"), "{stdout}");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), UNFORMATTED);

    // Once the files are formatted, there is nothing to show.
    assert!(format(&dir, &[]).status.success());
    let output = format(&dir, &["--diff"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
}

#[test]
fn format_names_the_project_file_whose_files_it_formats() {
    // The project lists a folder beside its own: its files are formatted too.
    let dir = scratch(
        "format-project",
        &[
            (
                "App/App.pproj",
                "<Project><InputFiles><PFile>./PSrc/</PFile><PFile>../Common/</PFile>\
                 </InputFiles></Project>",
            ),
            ("App/PSrc/Main.p", "machine Main { start state S { } }\n"),
            ("Common/Done.p", "event   eDone ;\n"),
        ],
    );
    let output = format(&dir.join("App"), &[]);
    let stderr = String::from_utf8(output.stderr).unwrap();
    let project = dir.join("App/App.pproj");
    assert!(
        stderr.contains(&format!(".. Found P project file: {}\n", project.display())),
        "{stderr}"
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let common = dir.join("Common/Done.p");
    assert!(
        stdout.contains(&format!("Formatted {}\n", common.display())),
        "{stdout}"
    );
}

/// Main pings itself forever, so every run takes all the steps it may.
const PING_FOREVER: &str = r#"
event Ping;
machine Main {
    start state Loop {
        entry { send this, Ping; }
        on Ping do { send this, Ping; }
    }
}
"#;

#[test]
fn verify_counts_the_runs_that_stop_at_the_step_limit() {
    let stdout = verify(
        "step-limit",
        PING_FOREVER,
        &["--strategy", "random", "-i", "4", "-s", "100"],
    );
    assert!(
        stdout.contains(
            "... Found 0 bugs.\n\
             ... 4 of 4 runs stopped at the limit of 100 steps (-s) before the program finished.\n"
        ),
        "{stdout}"
    );
}

#[test]
fn verify_prints_the_seed_of_its_random_choices() {
    let args = ["-i", "1", "-s", "10"];
    let stdout = verify(
        "seed",
        PING_FOREVER,
        &[&args[..], &["--seed", "42"]].concat(),
    );
    assert!(stdout.contains("max steps: 10, seed: 42\n"), "{stdout}");

    // Without --seed, Party picks one, so that the check can be repeated.
    let stdout = verify("random-seed", PING_FOREVER, &args);
    let seed = stdout
        .split("max steps: 10, seed: ")
        .nth(1)
        .and_then(|rest| rest.lines().next());
    assert!(
        seed.is_some_and(|seed| seed.parse::<u64>().is_ok()),
        "{stdout}"
    );
}

/// Main tosses one coin, so the test has two schedules.
const ONE_COIN: &str = r#"
machine Main {
    start state Toss {
        entry { if ($) { goto Heads; } else { goto Tails; } }
    }
    state Heads { }
    state Tails { }
}
test TestCoin [main = Main]: { Main };
"#;

#[test]
fn verify_says_when_dfs_explored_every_schedule() {
    let stdout = verify("dfs-every-schedule", ONE_COIN, &["--strategy", "dfs"]);
    assert!(
        stdout.contains(
            "... Found 0 bugs.\n\
             ... DFS explored all 2 schedules of TestCoin.\n\
             ... In these schedules, a handler paused at a send, new or receive goes on only \
             after the handlers that ran meanwhile have finished. Upstream P also runs schedules \
             that switch between unfinished handlers.\n"
        ),
        "{stdout}"
    );

    // A program without choices has a single schedule.
    let stdout = verify(
        "dfs-one-schedule",
        "machine Main { start state Idle { } }",
        &["--strategy", "dfs"],
    );
    assert!(
        stdout.contains("... DFS explored the one schedule of Main.\n"),
        "{stdout}"
    );

    // One run is not every schedule.
    let stdout = verify("dfs-one-run", ONE_COIN, &["--strategy", "dfs", "-i", "1"]);
    assert!(!stdout.contains("DFS explored"), "{stdout}");

    // The only schedule stops at the step limit, so DFS did not see its end.
    let stdout = verify("dfs-step-limit", PING_FOREVER, &["--strategy", "dfs"]);
    assert!(!stdout.contains("DFS explored"), "{stdout}");
}

/// Two clients call a server with a send, then a receive. A run stalls when
/// the server, about to reply to one client, lets the other client run: that
/// client sends its request and waits for the reply, and the server can
/// reply only once Party resumes it, which Party does after the client's
/// handler finishes. Upstream P would resume the server.
const RECEIVING_CLIENTS: &str = r#"
event Req: Client;
event Resp;
machine Server {
    start state Serve {
        on Req do (client: Client) { send client, Resp; }
    }
}
machine Client {
    start state Call {
        entry (server: Server) {
            send server, Req, this;
            receive { case Resp: { } }
        }
    }
}
machine Main {
    start state Init {
        entry {
            var server: Server;
            server = new Server();
            new Client(server);
            new Client(server);
        }
    }
}
"#;

#[test]
fn verify_counts_the_runs_that_stall_in_a_receive() {
    let stdout = verify("stalled-receive", RECEIVING_CLIENTS, &["--strategy", "dfs"]);
    assert!(
        stdout.contains(
            "... Found 0 bugs.\n\
             ... 10 of 62 runs stopped in a receive that Party cannot continue (a limit of Party, \
             not a deadlock). Waiting for the event in a state that handles it, instead of in a \
             'receive', avoids this.\n"
        ),
        "{stdout}"
    );
    assert!(!stdout.contains("limit of 3000 steps"), "{stdout}");
}

/// As in `party lint . | head -1`: once the reader is gone, Party stops
/// quietly, as other command-line tools do, instead of panicking.
#[cfg(unix)]
#[test]
fn party_stops_quietly_when_its_output_pipe_closes() {
    use std::io::Read;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};

    // Party lists the files it loads, and these are enough that the list
    // overfills the pipe: Party is still printing when the reader goes away.
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("closed-pipe");
    let _ = std::fs::remove_dir_all(&dir); // what an earlier run left, if anything
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..4000 {
        std::fs::write(dir.join(format!("e{i}.p")), format!("event e{i};\n")).unwrap();
    }

    let mut party = Command::new(env!("CARGO_BIN_EXE_party"))
        .arg("lint")
        .arg(&dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = [0u8; 1];
    // Read a byte, then drop the pipe's only reader.
    party.stdout.take().unwrap().read_exact(&mut first).unwrap();
    let output = party.wait_with_output().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("panicked"), "party panicked:\n{stderr}");
    assert_eq!(
        output.status.signal(),
        Some(libc::SIGPIPE),
        "status: {}",
        output.status
    );
}
