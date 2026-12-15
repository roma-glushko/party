//! Loading a program from disk as P does: which files belong to it, and how
//! their text is read.

use std::path::{Path, PathBuf};

/// A scratch directory for one test, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("party-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn write(&self, path: &str, contents: impl AsRef<[u8]>) -> &Self {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
        self
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn errors(path: &Path) -> Vec<String> {
    match party::compiler::compile(path) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    }
}

const MAIN: &str = "machine Main { start state S { } }\n";

#[test]
fn bytes_that_are_not_utf8_are_read_as_p_reads_them() {
    // A byte order mark, and Latin-1 'é' in a comment: P compiles this.
    let dir = Scratch::new("not-utf8-comment");
    dir.write(
        "main.p",
        [b"\xEF\xBB\xBF// caf\xE9\n".as_slice(), MAIN.as_bytes()].concat(),
    );
    assert!(errors(dir.path()).is_empty(), "{:?}", errors(dir.path()));
}

#[test]
fn bytes_that_are_not_utf8_in_code_are_an_error_not_a_crash() {
    let dir = Scratch::new("not-utf8-code");
    dir.write("main.p", [MAIN.as_bytes(), b"\xE9\n".as_slice()].concat());
    let errors = errors(dir.path());
    assert!(
        errors.len() == 1 && errors[0].contains("Lexer error"),
        "{errors:?}"
    );
}

#[test]
fn hidden_files_are_not_sources() {
    // Like the `._spec.p` metadata macOS left in upstream's Tutorial/5_Paxos.
    let dir = Scratch::new("hidden");
    dir.write("main.p", MAIN)
        .write("._main.p", b"\x00\x05\x16\x07\x00\x02\x00\x00\xAF");
    assert!(errors(dir.path()).is_empty(), "{:?}", errors(dir.path()));
}
