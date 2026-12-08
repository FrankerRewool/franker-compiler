use crate::Span;
use serde::Serialize;

/// Index of a file inside a [`SourceMap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct FileId(pub u32);

/// 1-based line and column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LineCol {
    pub line: u32,
    pub col: u32,
}

/// One source file loaded into the compiler.
#[derive(Debug)]
pub struct SourceFile {
    pub name: String,
    pub src: String,
    /// Byte offset of the start of every line. `line_starts[0] == 0`.
    line_starts: Vec<u32>,
}

impl SourceFile {
    fn new(name: String, src: String) -> Self {
        let mut line_starts = vec![0u32];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i as u32 + 1);
            }
        }
        Self { name, src, line_starts }
    }

    /// Line/column of a byte offset (1-based, column counts bytes).
    pub fn line_col(&self, pos: u32) -> LineCol {
        let line = match self.line_starts.binary_search(&pos) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        LineCol { line: line as u32 + 1, col: pos - self.line_starts[line] + 1 }
    }

    /// Text of a 1-based line, without the trailing newline.
    pub fn line_text(&self, line: u32) -> &str {
        let idx = (line - 1) as usize;
        let start = self.line_starts[idx] as usize;
        let end = self
            .line_starts
            .get(idx + 1)
            .map_or(self.src.len(), |&e| e as usize);
        self.src[start..end].trim_end_matches(['\n', '\r'])
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }
}

/// All source files participating in a compilation.
#[derive(Debug, Default)]
pub struct SourceMap {
    files: Vec<SourceFile>,
}

impl SourceMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_file(&mut self, name: impl Into<String>, src: impl Into<String>) -> FileId {
        let id = FileId(self.files.len() as u32);
        self.files.push(SourceFile::new(name.into(), src.into()));
        id
    }

    pub fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id.0 as usize]
    }

    pub fn files(&self) -> &[SourceFile] {
        &self.files
    }

    pub fn source(&self, id: FileId) -> &str {
        &self.files[id.0 as usize].src
    }

    /// The source text covered by `span`.
    pub fn snippet(&self, span: Span) -> &str {
        &self.files[span.file.0 as usize].src[span.start as usize..span.end as usize]
    }

    pub fn line_col(&self, span: Span) -> LineCol {
        self.file(span.file).line_col(span.start)
    }

    /// `path:line:col` for the start of a span.
    pub fn location_string(&self, span: Span) -> String {
        if span.is_dummy() {
            return "<unknown>".to_string();
        }
        let f = self.file(span.file);
        let lc = f.line_col(span.start);
        format!("{}:{}:{}", f.name, lc.line, lc.col)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_lookup() {
        let mut sm = SourceMap::new();
        let f = sm.add_file("a.c", "int x;\nint y;\n\nz");
        let file = sm.file(f);
        assert_eq!(file.line_col(0), LineCol { line: 1, col: 1 });
        assert_eq!(file.line_col(4), LineCol { line: 1, col: 5 });
        assert_eq!(file.line_col(7), LineCol { line: 2, col: 1 });
        assert_eq!(file.line_col(14), LineCol { line: 3, col: 1 });
        assert_eq!(file.line_col(15), LineCol { line: 4, col: 1 });
        assert_eq!(file.line_text(1), "int x;");
        assert_eq!(file.line_text(3), "");
        assert_eq!(file.line_text(4), "z");
        assert_eq!(file.line_count(), 4);
        assert_eq!(sm.snippet(Span::new(f, 4, 5)), "x");
        assert_eq!(sm.location_string(Span::new(f, 11, 12)), "a.c:2:5");
    }

    #[test]
    fn span_join() {
        let f = FileId(0);
        let a = Span::new(f, 3, 5);
        let b = Span::new(f, 10, 12);
        assert_eq!(a.to(b), Span::new(f, 3, 12));
        assert_eq!(Span::DUMMY.to(b), b);
        assert_eq!(a.to(Span::DUMMY), a);
    }
}
