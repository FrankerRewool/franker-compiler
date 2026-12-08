//! Make dependency rules: `frcc build --dep-file` (gcc's `-MD`/`-MMD` with
//! `-MF`, `-MT`, `-MP`; `scripts/frcc-cc` maps those options). The object
//! depends on its source and on every file an `#include` read.

use crate::{preprocess_unit, read_source, CompileError, Options};
use frc_diagnostics::{Diagnostics, SourceMap};
use std::path::Path;

/// What a rule says besides the files.
#[derive(Debug, Clone, Default)]
pub struct DepRule {
    /// The targets, used as given (gcc's `-MT`) but for a leading `./`
    /// (see [`format_rule`]).
    pub targets: Vec<String>,
    /// List the system headers too (`-MD`); without, as `-MMD`, only the
    /// others.
    pub system_headers: bool,
    /// An empty rule for every header (`-MP`), so that `make` does not stop
    /// when a header is deleted.
    pub phony: bool,
}

/// Preprocess `input` with `opts` and return its rule.
///
/// The files are those of [`frc_preprocessor::Dependencies::included`]: in
/// the order of their first inclusion, each once, spelled as they were
/// opened.
pub fn dependency_rule(input: &Path, opts: &Options, rule: &DepRule) -> Result<String, CompileError> {
    let mut sm = SourceMap::new();
    let mut diags = Diagnostics::new();
    let src = read_source(input)?;
    let pre = preprocess_unit(input, src, opts, &mut sm, &mut diags).map_err(|e| match e {
        // The unit was compiled before its rule is made: errors now mean
        // that a file changed in between.
        CompileError::Diagnostics => CompileError::Io(format!("'{}' no longer preprocesses without errors; no dependency file written", input.display())),
        other => other,
    })?;
    let headers: Vec<&Path> = pre.dependencies.included.iter().filter(|(_, system)| rule.system_headers || !system).map(|(p, _)| p.as_path()).collect();
    Ok(format_rule(&rule.targets, input, &headers, rule.phony))
}

/// `targets: source header…` with one prerequisite per continuation line,
/// as gcc writes it; with `phony`, then a line `header:` for every header
/// (as gcc 15 writes them; older releases put an empty line before each,
/// which make reads the same). Every name loses a leading `./` and the
/// slashes after it, repeatedly, as gcc's `apply_vpath` does (`./x.c` and
/// `.//inc/a.h` through `-I.//inc` are written `x.c`, `inc/a.h`; `inc/./a.h`
/// stays); the file names themselves (`__FILE__`) keep it.
pub fn format_rule(targets: &[String], source: &Path, headers: &[&Path], phony: bool) -> String {
    let mut s = targets.iter().map(|t| without_leading_dot_slash(t)).collect::<Vec<_>>().join(" ");
    s.push_str(": ");
    s.push_str(&escape(source));
    for h in headers {
        s.push_str(" \\\n ");
        s.push_str(&escape(h));
    }
    s.push('\n');
    if phony {
        for h in headers {
            s.push_str(&escape(h));
            s.push_str(":\n");
        }
    }
    s
}

/// A path as a prerequisite in a makefile: a space, `#` and `$` would end
/// the name, start a comment or a variable (gcc escapes the same).
fn escape(path: &Path) -> String {
    let mut out = String::new();
    for c in without_leading_dot_slash(&path.to_string_lossy()).chars() {
        match c {
            ' ' => out.push_str("\\ "),
            '#' => out.push_str("\\#"),
            '$' => out.push_str("$$"),
            c => out.push(c),
        }
    }
    out
}

/// `name` without a leading `./` and the separators after it, repeatedly.
fn without_leading_dot_slash(mut name: &str) -> &str {
    while let Some(rest) = name.strip_prefix('.').filter(|r| r.starts_with(std::path::is_separator)) {
        name = rest.trim_start_matches(std::path::is_separator);
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_written_as_gcc_writes_them() {
        let h1 = Path::new("include/a.h");
        let h2 = Path::new("odd dir/b#$.h");
        assert_eq!(format_rule(&["x.o".to_string()], Path::new("src/x.c"), &[h1, h2], false), "x.o: src/x.c \\\n include/a.h \\\n odd\\ dir/b\\#$$.h\n");
        assert_eq!(format_rule(&["a.o".to_string(), "b".to_string()], Path::new("x.c"), &[h1], true), "a.o b: x.c \\\n include/a.h\ninclude/a.h:\n");
        assert_eq!(format_rule(&["x.o".to_string()], Path::new("x.c"), &[], true), "x.o: x.c\n");
        // A leading `./` goes, from targets, the source and headers, as gcc
        // drops it (measured with gcc 15.2); `..` and an inner `./` stay.
        let headers = [Path::new("./inc/a.h"), Path::new(".//inc/sub/c.h"), Path::new("inc/./d.h"), Path::new("./../b.h")];
        assert_eq!(
            format_rule(&["././t.o".to_string(), ".//u.o".to_string()], Path::new("./x.c"), &headers, true),
            "t.o u.o: x.c \\\n inc/a.h \\\n inc/sub/c.h \\\n inc/./d.h \\\n ../b.h\ninc/a.h:\ninc/sub/c.h:\ninc/./d.h:\n../b.h:\n"
        );
        assert_eq!(without_leading_dot_slash("./"), "");
        assert_eq!(without_leading_dot_slash(".hidden/x.h"), ".hidden/x.h");
        assert_eq!(without_leading_dot_slash("../x.h"), "../x.h");
    }
}
