//! The `party` command as a process, as a shell runs it.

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
