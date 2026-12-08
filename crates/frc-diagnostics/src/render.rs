use crate::{Diagnostic, Severity, SourceMap};
use std::fmt::Write as _;

const RED: &str = "\x1b[1;31m";
const YELLOW: &str = "\x1b[1;33m";
const CYAN: &str = "\x1b[1;36m";
const BOLD: &str = "\x1b[1m";
const RESET: &str = "\x1b[0m";

fn severity_label(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
    }
}

fn severity_color(s: Severity) -> &'static str {
    match s {
        Severity::Error => RED,
        Severity::Warning => YELLOW,
        Severity::Note => CYAN,
    }
}

/// Render a diagnostic in the familiar `file:line:col: error: msg` style with
/// a source excerpt and caret underline.
pub fn render_text(diag: &Diagnostic, sm: &SourceMap, color: bool) -> String {
    let (c, b, r) = if color {
        (severity_color(diag.severity), BOLD, RESET)
    } else {
        ("", "", "")
    };
    let mut out = String::new();
    if let Some(span) = diag.span.filter(|s| !s.is_dummy()) {
        let _ = write!(out, "{b}{}: {r}", sm.location_string(span));
    }
    let _ = write!(out, "{c}{}{r}", severity_label(diag.severity));
    if let Some(code) = diag.code {
        let _ = write!(out, "{c}[{code}]{r}");
    }
    let _ = writeln!(out, ": {b}{}{r}", diag.message);

    if let Some(span) = diag.span.filter(|s| !s.is_dummy()) {
        render_excerpt(&mut out, sm, span, c, r);
    }
    for note in &diag.notes {
        if let Some(span) = note.span.filter(|s| !s.is_dummy()) {
            let _ = write!(out, "{b}{}: {r}", sm.location_string(span));
        }
        let _ = writeln!(out, "{CYAN_IF}note{r}: {}", note.message, CYAN_IF = if color { CYAN } else { "" });
        if let Some(span) = note.span.filter(|s| !s.is_dummy()) {
            render_excerpt(&mut out, sm, span, if color { CYAN } else { "" }, r);
        }
    }
    out
}

/// Longest source excerpt (in bytes) shown for one diagnostic. A longer
/// line (generated or minified code can be megabytes long) is clipped to
/// a window around the reported position, so the size of a rendered
/// diagnostic does not depend on the length of the line.
pub const MAX_EXCERPT_WIDTH: usize = 200;

fn render_excerpt(out: &mut String, sm: &SourceMap, span: crate::Span, c: &str, r: &str) {
    let file = sm.file(span.file);
    let lc = file.line_col(span.start);
    let line = file.line_text(lc.line);
    let gutter = format!("{}", lc.line);
    let pad = " ".repeat(gutter.len());
    let col0 = (lc.col - 1) as usize;
    // The window of the line that is shown, and the column inside it.
    let (shown, col0, before, after) = if line.len() > MAX_EXCERPT_WIDTH {
        let mut start = col0.min(line.len()).saturating_sub(MAX_EXCERPT_WIDTH / 2);
        while !line.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (start + MAX_EXCERPT_WIDTH).min(line.len());
        while !line.is_char_boundary(end) {
            end += 1;
        }
        (&line[start..end], col0.min(line.len()) - start, if start > 0 { "..." } else { "" }, if end < line.len() { "..." } else { "" })
    } else {
        (line, col0, "", "")
    };
    let _ = writeln!(out, "{pad} |");
    let _ = writeln!(out, "{gutter} | {before}{shown}{after}");
    // Caret under the span, clipped to the shown part of the first line.
    let line_end_pos = shown.len().saturating_sub(col0);
    let width = ((span.end - span.start) as usize).clamp(1, line_end_pos.max(1));
    let mut caret = " ".repeat(before.len());
    for ch in shown.chars().take(col0) {
        caret.push(if ch == '\t' { '\t' } else { ' ' });
    }
    let _ = writeln!(out, "{pad} | {caret}{c}{}{r}", "^".repeat(width));
}

/// Render one diagnostic as a JSON object (one line, no trailing newline).
pub fn render_json(diag: &Diagnostic, sm: &SourceMap) -> String {
    #[derive(serde::Serialize)]
    struct Loc<'a> {
        file: &'a str,
        line: u32,
        column: u32,
        end_line: u32,
        end_column: u32,
    }
    #[derive(serde::Serialize)]
    struct Note<'a> {
        message: &'a str,
        location: Option<Loc<'a>>,
    }
    #[derive(serde::Serialize)]
    struct Out<'a> {
        severity: Severity,
        code: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        category: Option<&'a str>,
        message: &'a str,
        location: Option<Loc<'a>>,
        notes: Vec<Note<'a>>,
    }
    let loc = |span: Option<crate::Span>| -> Option<Loc<'_>> {
        let span = span.filter(|s| !s.is_dummy())?;
        let f = sm.file(span.file);
        let a = f.line_col(span.start);
        let b = f.line_col(span.end);
        Some(Loc { file: &f.name, line: a.line, column: a.col, end_line: b.line, end_column: b.col })
    };
    let out = Out {
        severity: diag.severity,
        code: diag.code,
        category: diag.category,
        message: &diag.message,
        location: loc(diag.span),
        notes: diag.notes.iter().map(|n| Note { message: &n.message, location: loc(n.span) }).collect(),
    };
    serde_json::to_string(&out).expect("diagnostic serialization cannot fail")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Span;

    #[test]
    fn text_rendering() {
        let mut sm = SourceMap::new();
        let f = sm.add_file("t.c", "int main() {\n  return x;\n}\n");
        let d = Diagnostic::error("use of undeclared identifier 'x'")
            .with_span(Span::new(f, 22, 23))
            .with_code("E0101");
        let s = render_text(&d, &sm, false);
        assert_eq!(
            s,
            "t.c:2:10: error[E0101]: use of undeclared identifier 'x'\n  |\n2 |   return x;\n  |          ^\n"
        );
    }

    #[test]
    fn long_lines_are_clipped_around_the_position() {
        // A 1 MiB line: the excerpt must not grow with it.
        let mut src = "x".repeat(1 << 20);
        src.replace_range(700_000..700_003, "BAD");
        src.push_str("\nshort line\n");
        let mut sm = SourceMap::new();
        let f = sm.add_file("long.c", src);
        let text = render_text(&Diagnostic::error("oops").with_span(Span::new(f, 700_000, 700_003)), &sm, false);
        assert!(text.len() < 3 * MAX_EXCERPT_WIDTH, "{} bytes", text.len());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "long.c:1:700001: error: oops");
        assert!(lines[2].starts_with("1 | ...x") && lines[2].ends_with("x..."), "{}", lines[2]);
        // The carets are under the reported text.
        let at = lines[3].find("^^^").expect("carets");
        assert_eq!(&lines[2][at..at + 3], "BAD");
        assert_eq!(lines[3].matches('^').count(), 3);
        // Start and end of the long line; a short line is shown whole.
        let first = render_text(&Diagnostic::error("a").with_span(Span::new(f, 0, 1)), &sm, false);
        assert!(first.lines().nth(2).unwrap().starts_with("1 | xxx") && first.lines().nth(2).unwrap().ends_with("..."));
        assert_eq!(first.lines().nth(3).unwrap(), "  | ^");
        let last = render_text(&Diagnostic::error("b").with_span(Span::new(f, (1 << 20) - 1, 1 << 20)), &sm, false);
        assert!(last.lines().nth(2).unwrap().starts_with("1 | ...") && last.lines().nth(2).unwrap().ends_with('x'));
        assert!(last.len() < 3 * MAX_EXCERPT_WIDTH);
        let short = render_text(&Diagnostic::error("c").with_span(Span::new(f, (1 << 20) + 1, (1 << 20) + 6)), &sm, false);
        assert_eq!(short, "long.c:2:1: error: c\n  |\n2 | short line\n  | ^^^^^\n");
    }

    #[test]
    fn json_rendering() {
        let mut sm = SourceMap::new();
        let f = sm.add_file("t.c", "a b");
        let d = Diagnostic::warning("w").with_span(Span::new(f, 2, 3));
        let j = render_json(&d, &sm);
        assert_eq!(
            j,
            r#"{"severity":"warning","code":null,"message":"w","location":{"file":"t.c","line":1,"column":3,"end_line":1,"end_column":4},"notes":[]}"#
        );
    }

    #[test]
    fn counts() {
        let mut d = crate::Diagnostics::new();
        d.report(Diagnostic::warning("a"));
        assert!(!d.has_errors());
        d.report(Diagnostic::error("b"));
        assert!(d.has_errors());
        assert_eq!(d.error_count(), 1);
        assert_eq!(d.warning_count(), 1);
        let mut e = crate::Diagnostics::new();
        e.warnings_as_errors = true;
        e.report(Diagnostic::warning("a"));
        assert!(e.has_errors());
    }
}
