pub mod ast;
pub mod errors;
pub mod formatter;
pub mod lexer;
pub mod parser;
pub mod project;
pub mod token;
pub mod typecheck;
pub mod types;

use std::path::{Path, PathBuf};

use errors::CompileError;

/// Placeholder for a successfully compiled P program.
#[derive(Debug)]
pub struct CompiledProgram {
    pub programs: Vec<ast::Program>,
}

/// Compile the program at `path`: a P project (a `.pproj` file, or a directory
/// holding one) or a directory of `.p` files.
pub fn compile(path: &Path) -> Result<CompiledProgram, Vec<CompileError>> {
    let files = project::source_files(path).map_err(|e| vec![e])?;
    compile_files(&files)
}

/// Compile the program made of these source files.
pub fn compile_files(files: &[PathBuf]) -> Result<CompiledProgram, Vec<CompileError>> {
    let mut sources = Vec::new();
    for path in files {
        sources.push((path.clone(), read_source(path).map_err(|e| vec![e])?));
    }

    // Phase 1: Lex all sources
    let mut all_tokens = Vec::new();
    for (path, source) in &sources {
        match lexer::lex(source) {
            Ok(tokens) => all_tokens.push((path.clone(), tokens, source.clone())),
            Err(e) => {
                return Err(vec![CompileError::from_offset(
                    format!("Lexer error in {}: {e}", path.display()),
                    source,
                    e.offset,
                )]);
            }
        }
    }

    // Phase 2: Parse all sources
    let mut programs = Vec::new();
    let mut combined_source = String::new();
    for (_path, tokens, source) in all_tokens {
        let mut p = parser::Parser::new(tokens, source.clone());
        match p.parse_program() {
            Ok(prog) => {
                programs.push(prog);
                if !combined_source.is_empty() {
                    combined_source.push('\n');
                }
                combined_source.push_str(&source);
            }
            Err(e) => {
                return Err(vec![CompileError::from_offset(
                    format!("Parse error: {e}"),
                    &source,
                    e.span.start,
                )]);
            }
        }
    }

    // Phase 3: Type check
    typecheck::check_program(&programs, &combined_source)?;

    Ok(CompiledProgram { programs })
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
