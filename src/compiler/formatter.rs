//! P language formatter. Parses and re-emits .p files with consistent style.
//!
//! Style conventions:
//! - 2-space indentation
//! - No space before the colon in declarations: `var x: int;`, `event E: int;`
//! - Opening brace on same line, content on next line
//! - The blank lines of the source are kept, a run of them shrinks to one, and none opens or
//!   closes a block. Machines, states and functions with a body get one around them, and so does
//!   the first handler (on/defer/ignore) after entry/exit.
//! - Empty bodies on one line: `on E do { }`; a body with statements gets lines of its own
//! - A declaration, statement or header keeps the line breaks of the source, and each of its
//!   lines keeps its indentation relative to its first: the formatter neither joins nor wraps
//!   lines.
//! - Machine members grouped: variables, then states, then functions
//!
//! Comments are preserved from the original source (`format_program_with_source`):
//! - A comment on a line of its own stays on a line of its own, just before the code that
//!   followed it, or just before the closing `}` when nothing follows it in its block.
//! - An end-of-line comment stays at the end of the line of the code it followed.
//! - A comment inside a declaration, statement or header moves onto a line of its own just
//!   before it, or to the end of the line when it starts in the middle of a line.
//! - Comments stay with their machine member when members are regrouped.
//! - A `//` comment always ends its line: no code is ever printed after it.

use super::ast::*;
use super::token::{Span, SpannedToken};

/// Format `program`, re-inserting the comments of `source`, the text it was
/// parsed from. Fails with the span of the first PVerifier construct, which
/// the parser skips, so formatting would delete it.
pub fn format_program_with_source(program: &Program, source: &str) -> Result<String, Span> {
    if let Some(&span) = program.skipped.first() {
        return Err(span);
    }
    let mut f = Formatter::new(source);
    f.fmt_program(program);
    Ok(f.output)
}

/// Format a single expression as P source, in the formatter's style (no comment handling).
pub fn format_expr(expr: &Expr) -> String {
    let mut f = Formatter::new("");
    f.fmt_expr(expr);
    f.output
}

const INDENT: &str = "  ";

// ---- Comment extraction ----

#[derive(Debug, Clone)]
struct Comment {
    /// The comment as written; for a `//` comment without trailing whitespace.
    text: String,
    /// Byte offset of the opening `/`.
    start: usize,
    /// Byte offset just past the comment (for a `//` comment: its line terminator, or EOF).
    end: usize,
}

impl Comment {
    fn is_line_comment(&self) -> bool {
        self.text.starts_with("//")
    }
}

/// Extract all comments from `source`, in source order.
///
/// The lexer skips nothing but whitespace and comments, so the comments are exactly what is
/// left in the gaps between its `tokens`. A source that does not lex (`None`) is scanned as a
/// whole with the same rules.
fn extract_comments(source: &str, tokens: Option<&[SpannedToken]>) -> Vec<Comment> {
    let mut comments = Vec::new();
    match tokens {
        Some(tokens) => {
            let mut pos = 0;
            for tok in tokens {
                scan_comments(source, pos, tok.span.start, false, &mut comments);
                pos = tok.span.end;
            }
            scan_comments(source, pos, source.len(), false, &mut comments);
        }
        None => scan_comments(source, 0, source.len(), true, &mut comments),
    }
    comments
}

/// Collect the comments in `source[from..to]` with the lexer's rules: a `//` comment ends at
/// `\r` or `\n`, a `/*` comment at the first `*/` (an unclosed one runs to `to`). String
/// literals are skipped when `skip_strings` is set.
fn scan_comments(source: &str, from: usize, to: usize, skip_strings: bool, out: &mut Vec<Comment>) {
    let bytes = source.as_bytes();
    let to = to.min(bytes.len());
    let mut i = from;
    while i < to {
        let next = bytes.get(i + 1).copied();
        if bytes[i] == b'/' && next == Some(b'/') {
            let start = i;
            while i < to && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            let text = source[start..i].trim_end().to_string();
            out.push(Comment {
                text,
                start,
                end: i,
            });
        } else if bytes[i] == b'/' && next == Some(b'*') {
            let start = i;
            let body = (start + 2).min(to);
            i = match source[body..to].find("*/") {
                Some(k) => body + k + 2,
                None => to,
            };
            let text = source[start..i].to_string();
            out.push(Comment {
                text,
                start,
                end: i,
            });
        } else if bytes[i] == b'"' && skip_strings {
            i += 1;
            while i < to && bytes[i] != b'"' {
                i += if bytes[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
        } else {
            i += 1;
        }
    }
}

// ---- Formatter ----

/// The comments around the items of a list (declarations, machine members, state items,
/// statements, receive cases), by the place where they are printed. Indices refer to
/// `Formatter::comments`; items are in source order.
struct Gaps {
    /// End-of-line comments after the list's opening `{`.
    open_trailing: Vec<usize>,
    /// Per item: comments on the lines before it.
    leading: Vec<Vec<usize>>,
    /// Per item: comments after it on the same line.
    trailing: Vec<Vec<usize>>,
    /// Comments on the lines after the last item: before the closing `}` (or the end of file).
    dangling: Vec<usize>,
}

/// What separates a list item from the line before it.
#[derive(Clone, Copy)]
enum Sep {
    /// A line break: the item opens its block.
    Line,
    /// A line break, after a blank line where the source has one.
    AsInSource,
    /// A blank line.
    BlankLine,
}

/// A machine member, for printing members grouped by kind.
enum Member<'m> {
    Var(&'m VarDecl),
    State(&'m StateDecl),
    Fun(&'m FunDecl),
}

impl Member<'_> {
    /// Print order of the member's group: variables, then states, then functions.
    fn group(&self) -> u8 {
        match self {
            Member::Var(_) => 0,
            Member::State(_) => 1,
            Member::Fun(_) => 2,
        }
    }

    fn span(&self) -> Span {
        match self {
            Member::Var(v) => v.span,
            Member::State(s) => s.span,
            Member::Fun(f) => f.span,
        }
    }
}

struct Formatter<'a> {
    output: String,
    indent: usize,
    source: &'a str,
    /// The tokens of `source`: none when it does not lex.
    tokens: Vec<SpannedToken>,
    /// A statement printed on one line is being printed: it breaks its line where the source
    /// does, the statements inside it included.
    in_line: bool,
    comments: Vec<Comment>,
    /// `claimed[i]`: `comments[i]` has been written, or queued in `pending`.
    claimed: Vec<bool>,
    /// Comments to write at the end of the current output line, in source order.
    pending: Vec<usize>,
    /// The current output line ends with a `//` comment, so nothing more may go on it.
    line_comment_open: bool,
}

impl<'a> Formatter<'a> {
    fn new(source: &'a str) -> Self {
        let tokens = super::lexer::lex(source);
        let comments = extract_comments(source, tokens.as_deref().ok());
        Self {
            output: String::new(),
            indent: 0,
            source,
            tokens: tokens.unwrap_or_default(),
            in_line: false,
            claimed: vec![false; comments.len()],
            comments,
            pending: Vec::new(),
            line_comment_open: false,
        }
    }

    // ---- Output ----

    /// Append code. Code never goes on a line that ends in a `//` comment.
    fn push(&mut self, s: &str) {
        if self.line_comment_open && !s.is_empty() {
            self.raw_newline();
        }
        self.output.push_str(s);
    }

    /// End the current line, after its queued end-of-line comments, and indent the next one.
    fn newline(&mut self) {
        self.flush_pending();
        self.raw_newline();
    }

    /// End the current line and leave one blank line before the next.
    fn blank_line(&mut self) {
        self.flush_pending();
        self.trim_trailing_spaces();
        if !self.output.ends_with("\n\n") {
            if !self.output.ends_with('\n') {
                self.output.push('\n');
            }
            self.output.push('\n');
        }
        self.line_comment_open = false;
        self.push_indent();
    }

    /// End the current line without writing queued comments.
    fn raw_newline(&mut self) {
        self.trim_trailing_spaces();
        self.output.push('\n');
        self.line_comment_open = false;
        self.push_indent();
    }

    fn push_indent(&mut self) {
        for _ in 0..self.indent {
            self.output.push_str(INDENT);
        }
    }

    fn trim_trailing_spaces(&mut self) {
        while self.output.ends_with(' ') {
            self.output.pop();
        }
    }

    /// The current output line holds nothing but indentation.
    fn current_line_is_blank(&self) -> bool {
        let line_start = self.output.rfind('\n').map_or(0, |i| i + 1);
        self.output[line_start..].bytes().all(|b| b == b' ')
    }

    /// Break the line of a construct printed on one line, from `out_start` in the output and
    /// `lo..hi` in the source, where the source breaks it: before each token that starts a line
    /// there. Each new line keeps its indentation relative to the construct's first line, rounded
    /// up to whole steps of two spaces. When the printed tokens are not the source's, as when
    /// the formatter adds parentheses, nothing tells where the breaks go: the line stays whole.
    fn keep_line_breaks(&mut self, lo: usize, hi: usize, out_start: usize) {
        if self.in_line {
            return;
        }
        let first = self.tokens.partition_point(|t| t.span.start < lo);
        let source = &self.tokens[first..];
        let source = &source[..source.partition_point(|t| t.span.start < hi)];
        let breaks: Vec<usize> = (1..source.len())
            .filter(|&i| {
                self.source[source[i - 1].span.end..source[i].span.start].contains(['\n', '\r'])
            })
            .collect();
        if breaks.is_empty() {
            return;
        }
        let printed = &self.output[out_start..];
        let Ok(tokens) = super::lexer::lex(printed) else {
            return;
        };
        let same = tokens.len() == source.len()
            && tokens.iter().zip(source).all(|(p, s)| p.kind == s.kind);
        // A line break inside a string literal would throw the line's indentation off.
        if !same || printed.contains(['\n', '\r']) {
            return;
        }
        let base = indentation(self.source, source[0].span.start);
        let out_base = indentation(&self.output, out_start);
        let mut text = String::with_capacity(printed.len() + 8 * breaks.len());
        let mut copied = 0;
        for i in breaks {
            let relative = indentation(self.source, source[i].span.start).saturating_sub(base);
            text.push_str(&printed[copied..tokens[i - 1].span.end]);
            text.push('\n');
            text.push_str(&" ".repeat(out_base + relative.next_multiple_of(2)));
            copied = tokens[i].span.start;
        }
        text.push_str(&printed[copied..]);
        self.output.truncate(out_start);
        self.output.push_str(&text);
    }

    // ---- Comments ----

    fn write_comment(&mut self, i: usize) {
        self.output.push_str(&self.comments[i].text);
        self.line_comment_open = self.comments[i].is_line_comment();
    }

    /// Queue comments for the end of the current line.
    fn pend(&mut self, comments: Vec<usize>) {
        for i in comments {
            if !self.claimed[i] {
                self.claimed[i] = true;
                self.pending.push(i);
            }
        }
    }

    /// Write the queued comments at the end of the current line. Block comments can share the
    /// line; a `//` comment ends it, so the comments after it get lines of their own.
    fn flush_pending(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        let mut same_line = !self.line_comment_open && !self.current_line_is_blank();
        for i in pending {
            if same_line {
                self.trim_trailing_spaces();
                self.output.push_str("  ");
            } else if self.current_line_is_blank() {
                self.trim_trailing_spaces();
                self.push_indent();
            } else {
                self.raw_newline();
            }
            self.write_comment(i);
            if self.line_comment_open {
                same_line = false;
            }
        }
    }

    /// Write comments on lines of their own. Must be called at the start of a line (after its
    /// indentation); leaves the output at the start of a new line with the same indentation.
    fn emit_own_lines(&mut self, comments: &[usize]) {
        for &i in comments {
            if !self.claimed[i] {
                self.claimed[i] = true;
                self.write_comment(i);
                self.raw_newline();
            }
        }
    }

    /// Like `emit_own_lines`, keeping the blank line the source has before each comment, except
    /// before the first when `at_open`: it opens the file or a block. Returns whether it wrote
    /// any comment.
    fn emit_own_lines_spaced(&mut self, comments: &[usize], mut at_open: bool) -> bool {
        let mut wrote = false;
        for &i in comments {
            if self.claimed[i] {
                continue;
            }
            if !at_open && self.blank_line_before(self.comments[i].start) {
                self.blank_line();
            }
            self.claimed[i] = true;
            self.write_comment(i);
            self.raw_newline();
            at_open = false;
            wrote = true;
        }
        wrote
    }

    /// Write the comments on the lines before an item that starts at `start`, keeping the blank
    /// lines of the source between them and the item. Must be called at the start of a line.
    fn emit_leading(&mut self, leading: &[usize], start: usize) {
        if self.emit_own_lines_spaced(leading, true) && self.blank_line_before(start) {
            self.blank_line();
        }
    }

    /// The source has an empty line just before `pos`: only whitespace, holding at least two
    /// line breaks, separates it from the code or comment before it.
    fn blank_line_before(&self, pos: usize) -> bool {
        let before = &self.source[..pos];
        let gap = &before[before.trim_end().len()..];
        let breaks = gap.matches('\n').count() + gap.matches('\r').count();
        breaks - gap.matches("\r\n").count() >= 2
    }

    /// Unclaimed comments that start in `lo..hi`, in source order.
    fn comments_in(&self, lo: usize, hi: usize) -> Vec<usize> {
        let first = self.comments.partition_point(|c| c.start < lo);
        (first..self.comments.len())
            .take_while(|&i| self.comments[i].start < hi)
            .filter(|&i| !self.claimed[i])
            .collect()
    }

    /// The comments that continue the source line at `pos`: each preceded only by spaces, tabs
    /// or empty statements (`;`, which are not printed), and starting before `limit`.
    fn same_line_comments(&self, pos: usize, limit: usize) -> Vec<usize> {
        let bytes = self.source.as_bytes();
        let mut found = Vec::new();
        let mut p = pos;
        let mut k = self.comments.partition_point(|c| c.start < pos);
        loop {
            while p < limit && matches!(bytes.get(p), Some(b' ' | b'\t' | b'\x0c' | b';')) {
                p += 1;
            }
            match self.comments.get(k) {
                Some(c) if c.start == p && p < limit => {
                    found.push(k);
                    p = c.end;
                    k += 1;
                }
                _ => return found,
            }
        }
    }

    /// The end of the last code before `pos`, skipping back over whitespace and comments.
    fn code_end_before(&self, pos: usize) -> usize {
        let bytes = self.source.as_bytes();
        let mut p = pos.min(bytes.len());
        loop {
            while p > 0 && bytes[p - 1].is_ascii_whitespace() {
                p -= 1;
            }
            let k = self.comments.partition_point(|c| c.start < p);
            match k.checked_sub(1).map(|k| &self.comments[k]) {
                Some(c) if c.end >= p => p = c.start,
                _ => return p,
            }
        }
    }

    /// The offset of the first `byte` at or after `from` that is not inside a comment (the end
    /// of the source if there is none).
    fn find_code_byte(&self, from: usize, byte: u8) -> usize {
        let bytes = self.source.as_bytes();
        let mut k = self.comments.partition_point(|c| c.start < from);
        let mut i = from;
        while i < bytes.len() {
            match self.comments.get(k) {
                Some(c) if c.start <= i => {
                    i = i.max(c.end);
                    k += 1;
                }
                _ if bytes[i] == byte => return i,
                _ => i += 1,
            }
        }
        bytes.len()
    }

    /// Comments inside `lo..hi`, a construct that is printed without them: on lines of their own
    /// before it when it starts a line, otherwise at the end of the line.
    fn inner_comments(&mut self, lo: usize, hi: usize) {
        let comments = self.comments_in(lo, hi);
        if comments.is_empty() {
            return;
        }
        if self.pending.is_empty() && self.current_line_is_blank() {
            self.emit_own_lines(&comments);
        } else {
            self.pend(comments);
        }
    }

    /// Comments in the header `start..body_start` of a construct whose body (a block or a
    /// statement) is printed on the same line. Comments between the last header token and the
    /// body go to the end of that line; the others are inner comments.
    fn header_comments(&mut self, start: usize, body_start: usize) {
        if self.comments.is_empty() {
            return;
        }
        let code_end = self.code_end_before(body_start).max(start);
        self.inner_comments(start, code_end);
        let before_body = self.comments_in(code_end, body_start);
        self.pend(before_body);
    }

    /// Sort the comments around the items of a list into `Gaps`. `open` is the offset just past
    /// the list's opening `{` (`None` for the whole program), `close` the offset of its closing
    /// `}` (or the end of the source), and `spans` the items' spans in source order.
    fn classify_gaps(&self, open: Option<usize>, close: usize, spans: &[Span]) -> Gaps {
        let n = spans.len();
        let mut gaps = Gaps {
            open_trailing: Vec::new(),
            leading: vec![Vec::new(); n],
            trailing: vec![Vec::new(); n],
            dangling: Vec::new(),
        };
        if self.comments.is_empty() {
            return gaps;
        }
        let mut pos = open.unwrap_or(0);
        for k in 0..=n {
            let next = spans.get(k).map_or(close, |s| s.start);
            // End-of-line comments after the previous item, or after the opening brace.
            let eol = if k > 0 || open.is_some() {
                self.same_line_comments(pos, next)
            } else {
                Vec::new()
            };
            let rest: Vec<usize> = self
                .comments_in(pos, next)
                .into_iter()
                .filter(|i| !eol.contains(i))
                .collect();
            match k.checked_sub(1) {
                Some(prev) => gaps.trailing[prev] = eol,
                None => gaps.open_trailing = eol,
            }
            match spans.get(k) {
                Some(span) => {
                    gaps.leading[k] = rest;
                    pos = span.end;
                }
                None => gaps.dangling = rest,
            }
        }
        gaps
    }

    /// Start a list item that starts at `start` in the source: end the previous line as `sep`
    /// says, then write the comments before the item.
    fn begin_item(&mut self, sep: Sep, leading: &[usize], start: usize) {
        let first_line = leading
            .iter()
            .find(|&&i| !self.claimed[i])
            .map_or(start, |&i| self.comments[i].start);
        match sep {
            Sep::AsInSource if self.blank_line_before(first_line) => self.blank_line(),
            Sep::Line | Sep::AsInSource => self.newline(),
            Sep::BlankLine => self.blank_line(),
        }
        self.emit_leading(leading, start);
    }

    /// Close a `{ ... }` list: the comments after its last item get lines of their own, at the
    /// list's indentation, then the `}` follows. Each comment keeps the blank line the source has
    /// before it, except the one that opens an `empty` list.
    fn close_block(&mut self, dangling: &[usize], empty: bool) {
        self.flush_pending();
        let mut opens = empty;
        for &i in dangling {
            if !self.claimed[i] {
                self.claimed[i] = true;
                if !opens && self.blank_line_before(self.comments[i].start) {
                    self.blank_line();
                } else {
                    self.raw_newline();
                }
                self.write_comment(i);
                opens = false;
            }
        }
        self.indent -= 1;
        self.newline();
        self.push("}");
    }

    /// Safety net: comments inside a top-level declaration that were not printed with it go on
    /// lines of their own before it (`out_start`), so that no comment is ever lost.
    fn rescue_comments(&mut self, span: Span, out_start: usize) {
        let missed = self.comments_in(span.start, span.end);
        let mut text = String::new();
        for i in missed {
            self.claimed[i] = true;
            text.push_str(&self.comments[i].text);
            text.push('\n');
        }
        self.output.insert_str(out_start, &text);
    }

    // ---- Program ----

    fn fmt_program(&mut self, prog: &Program) {
        let spans: Vec<Span> = prog.decls.iter().map(decl_span).collect();
        let mut gaps = self.classify_gaps(None, self.source.len(), &spans);
        for (k, decl) in prog.decls.iter().enumerate() {
            match k.checked_sub(1).map(|prev| &prog.decls[prev]) {
                None => self.emit_leading(&gaps.leading[k], spans[k].start),
                Some(prev) => {
                    let sep = if is_block(prev) || is_block(decl) {
                        Sep::BlankLine
                    } else {
                        Sep::AsInSource
                    };
                    self.begin_item(sep, &gaps.leading[k], spans[k].start);
                }
            }

            let out_start = self.output.len();
            self.fmt_top_decl(decl);
            self.rescue_comments(decl_span(decl), out_start);
            self.pend(std::mem::take(&mut gaps.trailing[k]));
        }

        // Comments at the end of the file.
        self.flush_pending();
        let at_open = self.output.is_empty();
        if !at_open {
            self.raw_newline();
        }
        self.emit_own_lines_spaced(&gaps.dangling, at_open);
        let missed = self.comments_in(0, usize::MAX);
        self.emit_own_lines(&missed);
        if !self.output.ends_with('\n') {
            self.output.push('\n');
        }
    }

    fn fmt_top_decl(&mut self, decl: &TopDecl) {
        // Machines and functions print their own header and body; any other declaration is
        // printed on one line, with the comments inside it on lines of their own before it.
        let one_line = !matches!(
            decl,
            TopDecl::MachineDecl(_) | TopDecl::SpecMachineDecl(_) | TopDecl::FunDecl(_)
        );
        let span = decl_span(decl);
        if one_line {
            self.inner_comments(span.start, span.end);
        }
        let out_start = self.output.len();
        match decl {
            TopDecl::TypeDef(td) => self.fmt_typedef(td),
            TopDecl::EnumTypeDef(e) => self.fmt_enum(e),
            TopDecl::EventDecl(e) => self.fmt_event(e),
            TopDecl::EventSetDecl(es) => self.fmt_eventset(es),
            TopDecl::InterfaceDecl(i) => self.fmt_interface(i),
            TopDecl::MachineDecl(m) | TopDecl::SpecMachineDecl(m) => self.fmt_machine(m),
            TopDecl::FunDecl(f) => self.fmt_fun(f),
            TopDecl::ModuleDecl(m) => self.fmt_module(m),
            TopDecl::TestDecl(t) => self.fmt_test(t),
            TopDecl::ImplementationDecl(i) => self.fmt_implementation(i),
            TopDecl::GlobalParamDecl(g) => self.fmt_global_param(g),
        }
        if one_line {
            self.keep_line_breaks(span.start, span.end, out_start);
        }
    }

    // ---- Types ----

    fn fmt_type(&mut self, ty: &PType) {
        match ty {
            PType::Bool => self.push("bool"),
            PType::Int => self.push("int"),
            PType::Float => self.push("float"),
            PType::StringType => self.push("string"),
            PType::Event => self.push("event"),
            PType::Machine => self.push("machine"),
            PType::Data => self.push("data"),
            PType::Any => self.push("any"),
            PType::Seq(inner) => {
                self.push("seq[");
                self.fmt_type(inner);
                self.push("]");
            }
            PType::Set(inner) => {
                self.push("set[");
                self.fmt_type(inner);
                self.push("]");
            }
            PType::Map(k, v) => {
                self.push("map[");
                self.fmt_type(k);
                self.push(", ");
                self.fmt_type(v);
                self.push("]");
            }
            PType::Tuple(ts) => {
                self.push("(");
                for (i, t) in ts.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.fmt_type(t);
                }
                self.push(")");
            }
            PType::NamedTuple(fields) => {
                self.push("(");
                for (i, (name, ty)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.push(name);
                    self.push(": ");
                    self.fmt_type(ty);
                }
                self.push(")");
            }
            PType::Named(name) => self.push(name),
        }
    }

    // ---- Declarations ----

    fn fmt_typedef(&mut self, td: &TypeDefDecl) {
        self.push("type ");
        self.push(&td.name);
        if let Some(ty) = &td.ty {
            self.push(" = ");
            self.fmt_type(ty);
        }
        self.push(";");
    }

    fn fmt_enum(&mut self, e: &EnumTypeDefDecl) {
        self.push("enum ");
        self.push(&e.name);
        self.push(" { ");
        for (i, elem) in e.elements.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            self.push(&elem.name);
            if let Some(val) = elem.value {
                self.push(&format!(" = {val}"));
            }
        }
        self.push(" }");
    }

    fn fmt_event(&mut self, e: &EventDecl) {
        self.push("event ");
        self.push(&e.name);
        if let Some(payload) = &e.payload {
            self.push(": ");
            self.fmt_type(payload);
        }
        self.push(";");
    }

    fn fmt_eventset(&mut self, es: &EventSetDecl) {
        self.push("eventset ");
        self.push(&es.name);
        self.push(" = { ");
        self.push(&es.events.join(", "));
        self.push(" };");
    }

    fn fmt_interface(&mut self, i: &InterfaceDecl) {
        self.push("interface ");
        self.push(&i.name);
        self.push("(");
        if let Some(payload) = &i.payload {
            self.fmt_type(payload);
        }
        self.push(")");
        if let Some(receives) = &i.receives
            && !receives.is_empty()
        {
            self.push(" receives ");
            self.push(&receives.join(", "));
        }
        self.push(";");
    }

    fn fmt_global_param(&mut self, g: &GlobalParamDecl) {
        self.push("param ");
        self.push(&g.names.join(", "));
        self.push(": ");
        self.fmt_type(&g.ty);
        self.push(";");
    }

    // ---- Machine ----

    fn fmt_machine(&mut self, m: &MachineDecl) {
        let lbrace = self.find_code_byte(m.span.start, b'{');
        self.header_comments(m.span.start, lbrace);
        let out_start = self.output.len();
        if m.is_spec {
            self.push("spec ");
            self.push(&m.name);
            self.push(" observes ");
            if let Some(obs) = &m.observes {
                self.push(&obs.join(", "));
            }
        } else {
            self.push("machine ");
            self.push(&m.name);
        }

        if let Some(receives) = &m.receives
            && !receives.is_empty()
        {
            self.push(" receives ");
            self.push(&receives.join(", "));
            self.push(";");
        }
        if let Some(sends) = &m.sends
            && !sends.is_empty()
        {
            self.push(" sends ");
            self.push(&sends.join(", "));
            self.push(";");
        }
        self.keep_line_breaks(m.span.start, lbrace, out_start);

        self.push(" {");
        self.indent += 1;

        // Members are printed grouped (variables, states, functions), each with the comments
        // around it in the source, wherever it was declared.
        let mut members: Vec<Member> = Vec::new();
        members.extend(m.body.vars.iter().map(Member::Var));
        members.extend(m.body.states.iter().map(Member::State));
        members.extend(m.body.funs.iter().map(Member::Fun));
        members.sort_by_key(|member| member.span().start);
        let spans: Vec<Span> = members.iter().map(Member::span).collect();
        let mut gaps = self.classify_gaps(Some(lbrace + 1), m.span.end.saturating_sub(1), &spans);
        self.pend(std::mem::take(&mut gaps.open_trailing));

        let mut order: Vec<usize> = (0..members.len()).collect();
        order.sort_by_key(|&k| members[k].group());
        let mut prev_group = None;
        for k in order {
            let group = members[k].group();
            // Variables keep the source's blank lines between them; states and functions stand
            // apart from their neighbours.
            let sep = match prev_group {
                None => Sep::Line,
                Some(0) if group == 0 => Sep::AsInSource,
                Some(_) => Sep::BlankLine,
            };
            self.begin_item(sep, &gaps.leading[k], spans[k].start);
            match members[k] {
                Member::Var(var) => self.fmt_var_decl(var),
                Member::State(state) => self.fmt_state(state),
                Member::Fun(fun) => self.fmt_fun(fun),
            }
            self.pend(std::mem::take(&mut gaps.trailing[k]));
            prev_group = Some(group);
        }
        self.close_block(&gaps.dangling, members.is_empty());
    }

    fn fmt_var_decl(&mut self, v: &VarDecl) {
        self.inner_comments(v.span.start, v.span.end);
        let out_start = self.output.len();
        self.push("var ");
        self.push(&v.names.join(", "));
        self.push(": ");
        self.fmt_type(&v.ty);
        self.push(";");
        self.keep_line_breaks(v.span.start, v.span.end, out_start);
    }

    // ---- State ----

    fn fmt_state(&mut self, s: &StateDecl) {
        let lbrace = self.find_code_byte(s.span.start, b'{');
        self.header_comments(s.span.start, lbrace);
        if s.is_start {
            self.push("start ");
        }
        if let Some(Temperature::Hot) = s.temperature {
            self.push("hot ");
        }
        if let Some(Temperature::Cold) = s.temperature {
            self.push("cold ");
        }
        self.push("state ");
        self.push(&s.name);
        self.push(" {");
        self.indent += 1;

        let spans: Vec<Span> = s.items.iter().map(state_item_span).collect();
        let mut gaps = self.classify_gaps(Some(lbrace + 1), s.span.end.saturating_sub(1), &spans);
        self.pend(std::mem::take(&mut gaps.open_trailing));
        let mut had_entry_exit = false;
        for (k, item) in s.items.iter().enumerate() {
            let is_handler = matches!(
                item,
                StateBodyItem::OnEventDoAction(_)
                    | StateBodyItem::OnEventGotoState(_)
                    | StateBodyItem::Defer(_, _)
                    | StateBodyItem::Ignore(_, _)
            );

            let sep = if is_handler && had_entry_exit {
                had_entry_exit = false;
                Sep::BlankLine
            } else if k == 0 {
                Sep::Line
            } else {
                Sep::AsInSource
            };
            self.begin_item(sep, &gaps.leading[k], spans[k].start);
            self.fmt_state_item(item);
            self.pend(std::mem::take(&mut gaps.trailing[k]));

            if matches!(item, StateBodyItem::Entry(_) | StateBodyItem::Exit(_)) {
                had_entry_exit = true;
            }
        }
        self.close_block(&gaps.dangling, s.items.is_empty());
    }

    fn fmt_state_item(&mut self, item: &StateBodyItem) {
        let span = state_item_span(item);
        let body = state_item_body(item);
        // The header: all of the item but its body.
        let header_end = body.map_or(span.end, |body| body.span.start);
        match body {
            Some(_) => self.header_comments(span.start, header_end),
            None => self.inner_comments(span.start, span.end),
        }
        let out_start = self.output.len();
        match item {
            StateBodyItem::Entry(ee) => {
                self.push("entry");
                if let Some(fun_name) = &ee.fun_name {
                    self.push(" ");
                    self.push(fun_name);
                    self.push(";");
                } else if let Some(handler) = &ee.anon_handler {
                    self.fmt_handler_param(&handler.param);
                }
            }
            StateBodyItem::Exit(ee) => {
                self.push("exit");
                if let Some(fun_name) = &ee.fun_name {
                    self.push(" ");
                    self.push(fun_name);
                    self.push(";");
                }
            }
            StateBodyItem::Defer(events, _) => {
                self.push("defer ");
                self.push(&events.join(", "));
                self.push(";");
            }
            StateBodyItem::Ignore(events, _) => {
                self.push("ignore ");
                self.push(&events.join(", "));
                self.push(";");
            }
            StateBodyItem::OnEventDoAction(on) => {
                self.push("on ");
                self.push(&on.events.join(", "));
                self.push(" do");
                if let Some(fun_name) = &on.fun_name {
                    self.push(" ");
                    self.push(fun_name);
                    self.push(";");
                } else if let Some(handler) = &on.anon_handler {
                    self.fmt_handler_param(&handler.param);
                }
            }
            StateBodyItem::OnEventGotoState(on) => {
                self.push("on ");
                self.push(&on.events.join(", "));
                self.push(" goto ");
                self.push(&on.target);
                if let Some(fun_name) = &on.with_fun_name {
                    self.push(" with ");
                    self.push(fun_name);
                    self.push(";");
                } else if let Some(handler) = &on.with_anon_handler {
                    self.push(" with");
                    self.fmt_handler_param(&handler.param);
                } else {
                    self.push(";");
                }
            }
        }
        self.keep_line_breaks(span.start, header_end, out_start);
        if let Some(body) = body {
            self.push(" ");
            self.fmt_body_inline_or_block(body);
        }
    }

    fn fmt_handler_param(&mut self, param: &Option<FunParam>) {
        if let Some(p) = param {
            self.push(" (");
            self.push(&p.name);
            self.push(": ");
            self.fmt_type(&p.ty);
            self.push(")");
        }
    }

    /// A body that does nothing goes on one line, `{ }`, unless it holds comments.
    fn fmt_body_inline_or_block(&mut self, body: &FunctionBody) {
        let empty = body.var_decls.is_empty() && block_stmts(&body.stmts).next().is_none();
        if empty && self.comments_in(body.span.start, body.span.end).is_empty() {
            self.push("{ }");
        } else {
            self.fmt_function_body(body);
        }
    }

    // ---- Function ----

    fn fmt_fun(&mut self, f: &FunDecl) {
        // The header: all of the function but its body.
        let header_end = f.body.as_ref().map_or(f.span.end, |body| body.span.start);
        match &f.body {
            Some(_) => self.header_comments(f.span.start, header_end),
            None => self.inner_comments(f.span.start, f.span.end),
        }
        let out_start = self.output.len();
        self.push("fun ");
        self.push(&f.name);
        self.push("(");
        for (i, p) in f.params.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            self.push(&p.name);
            self.push(": ");
            self.fmt_type(&p.ty);
        }
        self.push(")");
        if let Some(ret) = &f.ret_type {
            self.push(": ");
            self.fmt_type(ret);
        }
        if let Some(interface) = &f.creates {
            self.push(" creates ");
            self.push(interface);
        }
        if f.body.is_none() {
            self.push(";");
        }
        self.keep_line_breaks(f.span.start, header_end, out_start);
        if let Some(body) = &f.body {
            self.push(" ");
            self.fmt_function_body(body);
        }
    }

    fn fmt_function_body(&mut self, body: &FunctionBody) {
        self.fmt_block(body.span, &body.var_decls, &body.stmts);
    }

    /// Print a `{ ... }` block (function body or compound statement) spanning `span`.
    fn fmt_block(&mut self, span: Span, var_decls: &[VarDecl], stmts: &[Stmt]) {
        let stmts: Vec<&Stmt> = block_stmts(stmts).collect();
        let spans: Vec<Span> = var_decls
            .iter()
            .map(|v| v.span)
            .chain(stmts.iter().map(|s| stmt_span(s)))
            .collect();
        let mut gaps = self.classify_gaps(Some(span.start + 1), span.end.saturating_sub(1), &spans);
        self.push("{");
        self.indent += 1;
        self.pend(std::mem::take(&mut gaps.open_trailing));
        for (k, var) in var_decls.iter().enumerate() {
            self.begin_item(item_sep(k), &gaps.leading[k], spans[k].start);
            self.fmt_var_decl(var);
            self.pend(std::mem::take(&mut gaps.trailing[k]));
        }
        for (j, stmt) in stmts.iter().enumerate() {
            let k = var_decls.len() + j;
            self.begin_item(item_sep(k), &gaps.leading[k], spans[k].start);
            self.fmt_stmt(stmt);
            self.pend(std::mem::take(&mut gaps.trailing[k]));
        }
        self.close_block(&gaps.dangling, spans.is_empty());
    }

    // ---- Statements ----

    fn fmt_stmt(&mut self, stmt: &Stmt) {
        let span = stmt_span(stmt);
        // The outermost statement printed on one line breaks its line where the source does,
        // the statements inside it included.
        let whole_line = prints_on_one_line(stmt) && !self.in_line;
        if whole_line {
            self.inner_comments(span.start, span.end);
            self.in_line = true;
        }
        let out_start = self.output.len();
        match stmt {
            Stmt::Compound(stmts, span) => self.fmt_block(*span, &[], stmts),
            Stmt::Assert { expr, message, .. } => {
                self.push("assert ");
                self.fmt_expr(expr);
                if let Some(msg) = message {
                    self.push(", ");
                    self.fmt_expr(msg);
                }
                self.push(";");
            }
            Stmt::Assume { expr, message, .. } => {
                self.push("assume ");
                self.fmt_expr(expr);
                if let Some(msg) = message {
                    self.push(", ");
                    self.fmt_expr(msg);
                }
                self.push(";");
            }
            Stmt::Print { message, .. } => {
                self.push("print ");
                self.fmt_expr(message);
                self.push(";");
            }
            Stmt::Return { value, .. } => {
                self.push("return");
                if let Some(v) = value {
                    self.push(" ");
                    self.fmt_expr(v);
                }
                self.push(";");
            }
            Stmt::Break(_) => self.push("break;"),
            Stmt::Continue(_) => self.push("continue;"),
            Stmt::Assign { lvalue, rvalue, .. } => {
                self.fmt_lvalue(lvalue);
                self.push(" = ");
                self.fmt_expr(rvalue);
                self.push(";");
            }
            Stmt::Insert {
                lvalue,
                index,
                value,
                ..
            } => {
                self.fmt_lvalue(lvalue);
                self.push(" += (");
                self.fmt_expr(index);
                self.push(", ");
                self.fmt_expr(value);
                self.push(");");
            }
            Stmt::AddToSet { lvalue, value, .. } => {
                self.fmt_lvalue(lvalue);
                self.push(" += (");
                self.fmt_expr(value);
                self.push(");");
            }
            Stmt::Remove { lvalue, key, .. } => {
                self.fmt_lvalue(lvalue);
                self.push(" -= (");
                // Unwrap Paren to avoid double-wrapping: -= ((x)) → -= (x)
                let inner = if let Expr::Paren(inner, _) = key {
                    inner
                } else {
                    key
                };
                self.fmt_expr(inner);
                self.push(");");
            }
            Stmt::While { cond, body, span } => {
                let body_start = stmt_span(body).start;
                self.header_comments(span.start, body_start);
                let header = self.output.len();
                self.push("while (");
                self.fmt_expr(cond);
                self.push(")");
                self.keep_line_breaks(span.start, body_start, header);
                self.push(" ");
                self.fmt_stmt(body);
            }
            Stmt::Foreach {
                item,
                collection,
                body,
                span,
            } => {
                let body_start = stmt_span(body).start;
                self.header_comments(span.start, body_start);
                let header = self.output.len();
                self.push("foreach (");
                self.push(item);
                self.push(" in ");
                self.fmt_expr(collection);
                self.push(")");
                self.keep_line_breaks(span.start, body_start, header);
                self.push(" ");
                self.fmt_stmt(body);
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
                span,
            } => {
                let then_span = stmt_span(then_branch);
                self.header_comments(span.start, then_span.start);
                let header = self.output.len();
                self.push("if (");
                self.fmt_expr(cond);
                self.push(")");
                self.keep_line_breaks(span.start, then_span.start, header);
                self.push(" ");
                self.fmt_stmt(then_branch);
                if let Some(eb) = else_branch {
                    // Comments around `else` go to the end of the `} else {` line.
                    let around_else = self.comments_in(then_span.end, stmt_span(eb).start);
                    self.pend(around_else);
                    self.push(" else ");
                    self.fmt_stmt(eb);
                }
            }
            Stmt::CtorStmt {
                interface, args, ..
            } => {
                self.push("new ");
                self.push(interface);
                self.push("(");
                self.fmt_expr_list(args);
                self.push(");");
            }
            Stmt::FunCall { name, args, .. } => {
                self.push(name);
                self.push("(");
                self.fmt_expr_list(args);
                self.push(");");
            }
            Stmt::Raise { event, args, .. } => {
                self.push("raise ");
                self.fmt_expr(event);
                if !args.is_empty() {
                    self.push(", ");
                    self.fmt_expr_list(args);
                }
                self.push(";");
            }
            Stmt::Send {
                target,
                event,
                args,
                ..
            } => {
                self.push("send ");
                self.fmt_expr(target);
                self.push(", ");
                self.fmt_expr(event);
                if !args.is_empty() {
                    self.push(", ");
                    self.fmt_expr_list(args);
                }
                self.push(";");
            }
            Stmt::Announce { event, args, .. } => {
                self.push("announce ");
                self.fmt_expr(event);
                if !args.is_empty() {
                    self.push(", ");
                    self.fmt_expr_list(args);
                }
                self.push(";");
            }
            Stmt::Goto { state, payload, .. } => {
                self.push("goto ");
                self.push(state);
                if !payload.is_empty() {
                    self.push(", ");
                    self.fmt_expr_list(payload);
                }
                self.push(";");
            }
            Stmt::Receive { cases, span } => {
                let lbrace = self.find_code_byte(span.start, b'{');
                self.header_comments(span.start, lbrace);
                self.push("receive {");
                self.indent += 1;
                let spans: Vec<Span> = cases.iter().map(|case| case.span).collect();
                let mut gaps =
                    self.classify_gaps(Some(lbrace + 1), span.end.saturating_sub(1), &spans);
                self.pend(std::mem::take(&mut gaps.open_trailing));
                for (k, case) in cases.iter().enumerate() {
                    self.begin_item(item_sep(k), &gaps.leading[k], case.span.start);
                    let body = &case.handler.body;
                    self.header_comments(case.span.start, body.span.start);
                    let header = self.output.len();
                    self.push("case ");
                    self.push(&case.events.join(", "));
                    self.push(" :");
                    self.fmt_handler_param(&case.handler.param);
                    self.keep_line_breaks(case.span.start, body.span.start, header);
                    self.push(" ");
                    self.fmt_body_inline_or_block(body);
                    self.pend(std::mem::take(&mut gaps.trailing[k]));
                }
                self.close_block(&gaps.dangling, cases.is_empty());
            }
            // Blocks leave empty statements out; elsewhere (`if (c) ;`) the `;` is the body.
            Stmt::NoStmt(_) => self.push(";"),
        }
        if whole_line {
            self.in_line = false;
            self.keep_line_breaks(span.start, span.end, out_start);
        }
    }

    // ---- Expressions ----

    fn fmt_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::IntLit(v, _) => self.push(&v.to_string()),
            Expr::FloatLit(v, _) => {
                let s = format!("{v}");
                if s.contains('.') {
                    self.push(&s);
                } else {
                    let s2 = format!("{v}.0");
                    self.push(&s2);
                }
            }
            Expr::BoolLit(v, _) => self.push(if *v { "true" } else { "false" }),
            Expr::StringLit(s, _) => {
                self.push("\"");
                self.push(s);
                self.push("\"");
            }
            Expr::NullLit(_) => self.push("null"),
            Expr::This(_) => self.push("this"),
            Expr::HaltEvent(_) => self.push("halt"),
            Expr::Nondet(_) => self.push("$"),
            Expr::FairNondet(_) => self.push("$$"),
            Expr::Iden(name, _) => self.push(name),
            Expr::UnnamedTuple(fields, _) => {
                self.push("(");
                for (i, f) in fields.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.fmt_expr(f);
                }
                if fields.len() == 1 {
                    self.push(",");
                }
                self.push(")");
            }
            Expr::NamedTuple(fields, _) => {
                self.push("(");
                for (i, (name, val)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.push(name);
                    self.push(" = ");
                    self.fmt_expr(val);
                }
                self.push(")");
            }
            Expr::NamedTupleAccess(base, field, _) => {
                self.fmt_expr(base);
                self.push(".");
                self.push(field);
            }
            Expr::TupleAccess(base, idx, _) => {
                self.fmt_expr(base);
                self.push(&format!(".{idx}"));
            }
            Expr::SeqMapAccess(base, index, _) => {
                self.fmt_expr(base);
                self.push("[");
                self.fmt_expr(index);
                self.push("]");
            }
            Expr::Keys(inner, _) => {
                self.push("keys(");
                self.fmt_expr(inner);
                self.push(")");
            }
            Expr::Values(inner, _) => {
                self.push("values(");
                self.fmt_expr(inner);
                self.push(")");
            }
            Expr::Sizeof(inner, _) => {
                self.push("sizeof(");
                self.fmt_expr(inner);
                self.push(")");
            }
            Expr::Default(ty, _) => {
                self.push("default(");
                self.fmt_type(ty);
                self.push(")");
            }
            Expr::New(name, args, _) => {
                self.push("new ");
                self.push(name);
                self.push("(");
                self.fmt_expr_list(args);
                self.push(")");
            }
            Expr::FunCall(name, args, _) => {
                self.push(name);
                self.push("(");
                self.fmt_expr_list(args);
                self.push(")");
            }
            Expr::Neg(inner, _) => {
                self.push("-");
                self.fmt_expr(inner);
            }
            Expr::Not(inner, _) => {
                self.push("!");
                self.fmt_expr(inner);
            }
            Expr::BinOp(op, lhs, rhs, _) => {
                self.fmt_expr(lhs);
                self.push(match op {
                    BinOp::Add => " + ",
                    BinOp::Sub => " - ",
                    BinOp::Mul => " * ",
                    BinOp::Div => " / ",
                    BinOp::Mod => " % ",
                    BinOp::Eq => " == ",
                    BinOp::Ne => " != ",
                    BinOp::Lt => " < ",
                    BinOp::Gt => " > ",
                    BinOp::Le => " <= ",
                    BinOp::Ge => " >= ",
                    BinOp::And => " && ",
                    BinOp::Or => " || ",
                    BinOp::In => " in ",
                });
                self.fmt_expr(rhs);
            }
            Expr::Cast(inner, ty, _) => {
                self.fmt_expr(inner);
                self.push(" as ");
                self.fmt_type(ty);
            }
            Expr::Choose(arg, _) => {
                self.push("choose(");
                if let Some(a) = arg {
                    self.fmt_expr(a);
                }
                self.push(")");
            }
            Expr::FormatString(fmt, args, _) => {
                self.push("format(\"");
                self.push(fmt);
                self.push("\"");
                for a in args {
                    self.push(", ");
                    self.fmt_expr(a);
                }
                self.push(")");
            }
            Expr::Paren(inner, _) => {
                self.push("(");
                self.fmt_expr(inner);
                self.push(")");
            }
        }
    }

    fn fmt_expr_list(&mut self, exprs: &[Expr]) {
        for (i, e) in exprs.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            self.fmt_expr(e);
        }
    }

    fn fmt_lvalue(&mut self, lv: &LValue) {
        match lv {
            LValue::Var(name, _) => self.push(name),
            LValue::NamedTupleField(base, field, _) => {
                self.fmt_lvalue(base);
                self.push(".");
                self.push(field);
            }
            LValue::TupleField(base, idx, _) => {
                self.fmt_lvalue(base);
                self.push(&format!(".{idx}"));
            }
            LValue::Index(base, index, _) => {
                self.fmt_lvalue(base);
                self.push("[");
                self.fmt_expr(index);
                self.push("]");
            }
        }
    }

    // ---- Module system ----

    fn fmt_mod_expr(&mut self, expr: &ModExpr) {
        match expr {
            ModExpr::Paren(inner) => {
                self.push("(");
                self.fmt_mod_expr(inner);
                self.push(")");
            }
            ModExpr::Primitive(binds) => {
                self.push("{ ");
                for (i, b) in binds.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.push(&b.machine);
                    if let Some(iface) = &b.interface {
                        self.push(" -> ");
                        self.push(iface);
                    }
                }
                self.push(" }");
            }
            ModExpr::Named(name) => self.push(name),
            ModExpr::Compose(exprs) => {
                self.push("compose ");
                for (i, e) in exprs.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.fmt_mod_expr(e);
                }
            }
            ModExpr::Union(exprs) => {
                self.push("union ");
                for (i, e) in exprs.iter().enumerate() {
                    if i > 0 {
                        self.push(", ");
                    }
                    self.fmt_mod_expr(e);
                }
            }
            ModExpr::HideEvents(events, inner) => {
                self.push("hidee ");
                self.push(&events.join(", "));
                self.push(" in ");
                self.fmt_mod_expr(inner);
            }
            ModExpr::HideInterfaces(ifaces, inner) => {
                self.push("hidei ");
                self.push(&ifaces.join(", "));
                self.push(" in ");
                self.fmt_mod_expr(inner);
            }
            ModExpr::AssertMod(monitors, inner) => {
                self.push("assert ");
                self.push(&monitors.join(", "));
                self.push(" in ");
                self.fmt_mod_expr(inner);
            }
            ModExpr::Rename(old, new, inner) => {
                self.push("rename ");
                self.push(old);
                self.push(" to ");
                self.push(new);
                self.push(" in ");
                self.fmt_mod_expr(inner);
            }
            ModExpr::MainMachine(machine, inner) => {
                self.push("main ");
                self.push(machine);
                self.push(" in ");
                self.fmt_mod_expr(inner);
            }
        }
    }

    fn fmt_module(&mut self, m: &ModuleDecl) {
        self.push("module ");
        self.push(&m.name);
        self.push(" = ");
        self.fmt_mod_expr(&m.expr);
        self.push(";");
    }

    fn fmt_test(&mut self, t: &TestDecl) {
        self.push("test ");
        if let Some(ranges) = &t.params {
            let ranges: Vec<String> = ranges
                .iter()
                .map(|r| {
                    let values: Vec<String> = r.values.iter().map(|v| v.to_string()).collect();
                    format!("{} in [{}]", r.name, values.join(", "))
                })
                .collect();
            self.push(&format!("param ({}) ", ranges.join(", ")));
        }
        if let Some(assume) = &t.assume_expr {
            self.push("assume ");
            self.fmt_expr(assume);
            self.push(" ");
        }
        match t.coverage {
            Some(TestCoverage::Pairwise) => self.push("pairwise "),
            Some(TestCoverage::Wise(n)) => self.push(&format!("({n} wise) ")),
            None => {}
        }
        self.push(&t.name);
        if let Some(main) = &t.main_machine {
            self.push(" [main = ");
            self.push(main);
            self.push("]");
        }
        self.push(": ");
        self.fmt_mod_expr(&t.module_expr);
        if let Some(abstraction) = &t.refines {
            self.push(" refines ");
            self.fmt_mod_expr(abstraction);
        }
        self.push(";");
    }

    fn fmt_implementation(&mut self, i: &ImplementationDecl) {
        self.push("implementation ");
        self.push(&i.name);
        if let Some(main) = &i.main_machine {
            self.push(" [main = ");
            self.push(main);
            self.push("]");
        }
        self.push(": ");
        self.fmt_mod_expr(&i.module_expr);
        self.push(";");
    }
}

// ---- Helpers ----

/// A declaration printed as a block of lines: a machine, or a function with a body. A blank line
/// sets it apart from its neighbours.
fn is_block(decl: &TopDecl) -> bool {
    match decl {
        TopDecl::MachineDecl(_) | TopDecl::SpecMachineDecl(_) => true,
        TopDecl::FunDecl(f) => f.body.is_some(),
        _ => false,
    }
}

/// The width of the indentation of the line of `text` that holds `pos`, with tab stops every
/// four columns.
fn indentation(text: &str, pos: usize) -> usize {
    let line_start = text[..pos].rfind(['\n', '\r']).map_or(0, |i| i + 1);
    let mut width = 0;
    for b in text[line_start..].bytes() {
        match b {
            b' ' => width += 1,
            b'\t' => width = (width / 4 + 1) * 4,
            _ => break,
        }
    }
    width
}

/// The separator before the `k`th item of a list whose items keep the source's blank lines.
fn item_sep(k: usize) -> Sep {
    if k == 0 { Sep::Line } else { Sep::AsInSource }
}

fn decl_span(decl: &TopDecl) -> Span {
    match decl {
        TopDecl::TypeDef(d) => d.span,
        TopDecl::EnumTypeDef(d) => d.span,
        TopDecl::EventDecl(d) => d.span,
        TopDecl::EventSetDecl(d) => d.span,
        TopDecl::InterfaceDecl(d) => d.span,
        TopDecl::MachineDecl(d) | TopDecl::SpecMachineDecl(d) => d.span,
        TopDecl::FunDecl(d) => d.span,
        TopDecl::ModuleDecl(d) => d.span,
        TopDecl::TestDecl(d) => d.span,
        TopDecl::ImplementationDecl(d) => d.span,
        TopDecl::GlobalParamDecl(d) => d.span,
    }
}

fn state_item_span(item: &StateBodyItem) -> Span {
    match item {
        StateBodyItem::Entry(ee) => ee.span,
        StateBodyItem::Exit(ee) => ee.span,
        StateBodyItem::Defer(_, s) | StateBodyItem::Ignore(_, s) => *s,
        StateBodyItem::OnEventDoAction(on) => on.span,
        StateBodyItem::OnEventGotoState(on) => on.span,
    }
}

/// The body of a state item's anonymous handler, if it has one.
fn state_item_body(item: &StateBodyItem) -> Option<&FunctionBody> {
    let handler = match item {
        StateBodyItem::Entry(ee) | StateBodyItem::Exit(ee) => ee.anon_handler.as_ref(),
        StateBodyItem::OnEventDoAction(on) => on.anon_handler.as_ref(),
        StateBodyItem::OnEventGotoState(on) => on.with_anon_handler.as_ref(),
        StateBodyItem::Defer(..) | StateBodyItem::Ignore(..) => None,
    };
    handler.map(|h| &h.body)
}

/// The statements of a block, without empty statements (`;`), which are not printed.
fn block_stmts(stmts: &[Stmt]) -> impl Iterator<Item = &Stmt> {
    stmts.iter().filter(|s| !matches!(s, Stmt::NoStmt(_)))
}

/// Whether a statement is printed on a single line: it contains no block.
fn prints_on_one_line(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Compound(..) | Stmt::Receive { .. } => false,
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            prints_on_one_line(then_branch) && else_branch.as_deref().is_none_or(prints_on_one_line)
        }
        Stmt::While { body, .. } | Stmt::Foreach { body, .. } => prints_on_one_line(body),
        _ => true,
    }
}

fn stmt_span(stmt: &Stmt) -> Span {
    match stmt {
        Stmt::Compound(_, s) => *s,
        Stmt::Assert { span, .. } => *span,
        Stmt::Assume { span, .. } => *span,
        Stmt::Print { span, .. } => *span,
        Stmt::Return { span, .. } => *span,
        Stmt::Break(s) | Stmt::Continue(s) | Stmt::NoStmt(s) => *s,
        Stmt::Assign { span, .. } => *span,
        Stmt::Insert { span, .. } => *span,
        Stmt::AddToSet { span, .. } => *span,
        Stmt::Remove { span, .. } => *span,
        Stmt::While { span, .. } => *span,
        Stmt::Foreach { span, .. } => *span,
        Stmt::If { span, .. } => *span,
        Stmt::CtorStmt { span, .. } => *span,
        Stmt::FunCall { span, .. } => *span,
        Stmt::Raise { span, .. } => *span,
        Stmt::Send { span, .. } => *span,
        Stmt::Announce { span, .. } => *span,
        Stmt::Goto { span, .. } => *span,
        Stmt::Receive { span, .. } => *span,
    }
}
