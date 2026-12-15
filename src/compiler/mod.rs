pub mod ast;
mod effects;
pub mod errors;
pub mod formatter;
pub mod lexer;
pub mod parser;
pub mod project;
pub mod token;
pub mod typecheck;
pub mod types;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use errors::CompileError;

/// A parsed and type-checked P program.
#[derive(Debug, Clone)]
pub struct CompiledProgram {
    pub programs: Vec<ast::Program>,
    /// The program's source files, numbered as `Span::file` numbers them.
    pub files: Arc<[SourceFile]>,
}

impl CompiledProgram {
    /// Wraps already-parsed programs whose source files are not known.
    pub fn from_programs(programs: Vec<ast::Program>) -> Self {
        Self {
            programs,
            files: Arc::new([]),
        }
    }
}

/// Compile the program at `path`: a P project (a `.pproj` file, or a directory
/// holding one), a directory of `.p` files, or a single `.p` file.
pub fn compile(path: &Path) -> Result<CompiledProgram, Vec<CompileError>> {
    let files = project::source_files(path).map_err(|e| vec![e])?;
    compile_files(&files)
}

/// A source file of a program: where it is, and its text.
#[derive(Debug, Clone)]
pub struct SourceFile {
    pub path: PathBuf,
    pub text: String,
}

/// Compile the program made of these source files.
pub fn compile_files(paths: &[PathBuf]) -> Result<CompiledProgram, Vec<CompileError>> {
    let mut files = Vec::new();
    for path in paths {
        let text = read_source(path).map_err(|e| vec![e])?;
        files.push(SourceFile {
            path: path.clone(),
            text,
        });
    }
    compile_sources(files)
}

/// Compile source files already in memory as one program.
pub fn compile_sources(files: Vec<SourceFile>) -> Result<CompiledProgram, Vec<CompileError>> {
    // Phase 1: Lex all sources. Each token's span records its file's index.
    let mut all_tokens = Vec::new();
    for (index, file) in files.iter().enumerate() {
        match lexer::lex_file(&file.text, index) {
            Ok(tokens) => all_tokens.push(tokens),
            Err(e) => {
                return Err(vec![
                    CompileError::from_offset(format!("Lexer error: {e}"), &file.text, e.offset)
                        .in_file(&file.path),
                ]);
            }
        }
    }

    // Phase 2: Parse all sources
    let mut programs = Vec::new();
    for (tokens, file) in all_tokens.into_iter().zip(&files) {
        let mut p = parser::Parser::new(tokens, file.text.clone());
        match p.parse_program() {
            Ok(prog) => programs.push(prog),
            Err(e) => {
                return Err(vec![
                    CompileError::from_offset(
                        format!("Parse error: {e}"),
                        &file.text,
                        e.span.start,
                    )
                    .in_file(&file.path),
                ]);
            }
        }
    }

    // Phase 3: Type check
    typecheck::check_program(&programs, &files)?;

    Ok(CompiledProgram {
        programs,
        files: files.into(),
    })
}

/// The text of a P source file, read as P reads it (.NET's `File.ReadAllText`):
/// a UTF-8 byte order mark is dropped, and bytes that are not UTF-8 become
/// U+FFFD, so they are an error only where the lexer meets them.
fn read_source(path: &Path) -> Result<String, CompileError> {
    let bytes = std::fs::read(path)
        .map_err(|e| CompileError::new(format!("cannot read {}: {e}", path.display())))?;
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    Ok(String::from_utf8_lossy(bytes).into_owned())
}
