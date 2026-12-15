use std::path::{Path, PathBuf};

/// A compilation error with location info.
#[derive(Debug, Clone)]
pub struct CompileError {
    pub message: String,
    /// The source file the error is in, when it is in one.
    pub file: Option<PathBuf>,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

/// `file:line:col: message`, leaving out what is not known.
impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut location = Vec::new();
        if let Some(file) = &self.file {
            location.push(file.display().to_string());
        }
        if let Some(line) = self.line {
            location.push(line.to_string());
            if let Some(col) = self.column {
                location.push(col.to_string());
            }
        }
        if location.is_empty() {
            write!(f, "{}", self.message)
        } else {
            write!(f, "{}: {}", location.join(":"), self.message)
        }
    }
}

impl CompileError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            file: None,
            line: None,
            column: None,
        }
    }

    pub fn in_file(mut self, file: &Path) -> Self {
        self.file = Some(file.to_path_buf());
        self
    }

    pub fn at(mut self, line: usize, column: usize) -> Self {
        self.line = Some(line);
        self.column = Some(column);
        self
    }

    /// Compute line/column from a byte offset in source text.
    pub fn from_offset(message: impl Into<String>, source: &str, offset: usize) -> Self {
        let (line, col) = offset_to_line_col(source, offset);
        Self {
            message: message.into(),
            file: None,
            line: Some(line),
            column: Some(col),
        }
    }
}

/// Convert a byte offset to 1-based line and column.
pub fn offset_to_line_col(source: &str, offset: usize) -> (usize, usize) {
    let mut line = 1;
    let mut col = 1;
    for (i, ch) in source.char_indices() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}
