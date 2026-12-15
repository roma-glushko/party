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

const TIMER: &str = "event eTimeout;\nmachine Timer { start state S { } }\n";

fn relative_names(dir: &Scratch, files: &[PathBuf]) -> Vec<String> {
    files
        .iter()
        .map(|f| {
            f.strip_prefix(dir.path())
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[test]
fn a_project_is_the_files_its_pproj_lists() {
    // Each file that must not be read would fail to parse. Files come in the
    // order the project lists them, as in P, not sorted by path.
    let dir = Scratch::new("pproj-layout");
    dir.write(
        "App.pproj",
        "<!-- an app -->\n<Project>\n<ProjectName>App</ProjectName>\n<InputFiles>\n\
         \t<PFile>./PSrc/</PFile>\n\t<PFile>./PSpec/</PFile>\n\t<PFile>./PTst/Test.p</PFile>\n\
         \t<!-- <PFile>./Old/</PFile> -->\n\
         </InputFiles>\n<OutputDir>./PGenerated/</OutputDir>\n</Project>\n",
    )
    .write("PSrc/Main.p", MAIN)
    .write("PSrc/nested/Timer.p", TIMER)
    .write("PSrc/._Main.p", b"\x00\xAF")
    .write("PSpec/Spec.p", "event eSeen;\n")
    .write("PTst/Test.p", "event eDone;\n")
    .write("PTst/Unlisted.p", "not P\n")
    .write("Old/Stale.p", "not P\n")
    .write("Loose.p", "not P\n");
    let files = party::compiler::project::source_files(dir.path()).unwrap();
    assert_eq!(
        relative_names(&dir, &files),
        [
            "PSrc/Main.p",
            "PSrc/nested/Timer.p",
            "PSpec/Spec.p",
            "PTst/Test.p"
        ]
    );
    assert!(errors(dir.path()).is_empty(), "{:?}", errors(dir.path()));
    // The project file can be named directly too.
    assert!(errors(&dir.path().join("App.pproj")).is_empty());
}

#[test]
fn without_a_project_file_the_folders_directly_inside_are_searched_too() {
    // As P does when it finds no .pproj: the folder's own .p files and those one folder down,
    // but none deeper.
    let dir = Scratch::new("no-pproj-layout");
    dir.write("PSrc/Main.p", MAIN)
        .write("PSpec/Spec.p", "event eSeen;\n")
        .write("PTst/Test.p", "event eDone;\n")
        .write("Top.p", "event eTop;\n")
        .write("PSrc/nested/Deep.p", "not P\n");
    let files = party::compiler::project::source_files(dir.path()).unwrap();
    assert_eq!(
        relative_names(&dir, &files),
        ["PSpec/Spec.p", "PSrc/Main.p", "PTst/Test.p", "Top.p"]
    );
    assert!(errors(dir.path()).is_empty(), "{:?}", errors(dir.path()));
}

#[test]
fn a_program_without_p_files_is_an_error_that_says_where_party_looked() {
    let dir = Scratch::new("no-p-files");
    dir.write("models/PSrc/Main.p", MAIN);
    let error = party::compiler::project::source_files(dir.path()).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "No .p files found in {} or in the directories directly inside it. \
             A .pproj project file there can list .p files in other directories.",
            dir.path().display()
        )
    );

    dir.write("App.pproj", "<Project><InputFiles></InputFiles></Project>");
    let error = party::compiler::project::source_files(dir.path()).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "{} lists no .p files",
            dir.path().join("App.pproj").display()
        )
    );
}

#[test]
fn included_projects_are_found_relative_to_the_including_project() {
    // Timer is included twice under different paths, and includes App back:
    // it is still read once, so nothing is declared twice.
    let dir = Scratch::new("pproj-include");
    dir.write(
        "Common/Timer/Timer.pproj",
        "<Project><InputFiles><PFile>./PSrc/</PFile></InputFiles>\
         <IncludeProject>../../App/App.pproj</IncludeProject></Project>",
    )
    .write("Common/Timer/PSrc/Timer.p", TIMER)
    .write(
        "App/App.pproj",
        "<Project>\n<InputFiles><PFile>./PSrc/</PFile></InputFiles>\n\
         <IncludeProject>../Common/Timer/Timer.pproj</IncludeProject>\n\
         <IncludeProject>../Common/Timer/../Timer/Timer.pproj</IncludeProject>\n</Project>\n",
    )
    .write(
        "App/PSrc/Main.p",
        "machine Main { start state S { entry { new Timer(); } } }\n",
    );
    assert!(
        errors(&dir.path().join("App")).is_empty(),
        "{:?}",
        errors(&dir.path().join("App"))
    );
}

#[test]
fn a_missing_included_project_is_an_error() {
    let dir = Scratch::new("pproj-missing-include");
    dir.write(
        "App.pproj",
        "<Project><InputFiles><PFile>./</PFile></InputFiles>\
         <IncludeProject>../Nowhere/X.pproj</IncludeProject></Project>",
    )
    .write("Main.p", MAIN);
    let errors = errors(dir.path());
    assert!(
        errors.len() == 1 && errors[0].contains("which does not exist"),
        "{errors:?}"
    );
}

#[test]
fn errors_say_which_file_and_line_they_are_in() {
    // Every error here is in the second file, so each must name it, with the
    // line and column counted in it, whichever check finds the error.
    let dir = Scratch::new("locations");
    dir.write(
        "a.p",
        "event eA;\n\nmachine Main {\n  start state S { }\n}\n",
    )
    .write(
        "b.p",
        "// the second file\nmachine Other {\n  state S {\n    on eB goto T;\n  }\n}\n\n\
         fun F(): int {\n  return true;\n}\n",
    );
    let b = dir.path().join("b.p");
    let b = b.display();
    assert_eq!(
        errors(dir.path()),
        [
            format!("{b}:2:1: machine 'Other' does not have a start state"),
            format!(
                "{b}:3:3: state 'T' referenced in transition from 'S' on event 'eB' does not exist in machine 'Other'"
            ),
            format!("{b}:3:3: unknown event 'eB' in handler of state 'S' in machine 'Other'"),
            format!("{b}:9:3: return type mismatch: expected int, got bool"),
        ]
    );
}

#[test]
fn syntax_errors_say_which_file_and_line_they_are_in() {
    let dir = Scratch::new("syntax-locations");
    dir.write("a.p", MAIN).write(
        "b.p",
        "\nmachine Other {\n  start state S { entry { goto ; } }\n}\n",
    );
    let b = dir.path().join("b.p");
    assert_eq!(
        errors(dir.path()),
        [format!(
            "{}:3:32: Parse error: expected identifier, got ';' (Semi)",
            b.display()
        )]
    );
}
