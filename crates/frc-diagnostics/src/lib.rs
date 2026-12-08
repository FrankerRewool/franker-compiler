//! Source positions, source map and diagnostics shared by every FRC crate.
//!
//! Design: a [`Span`] is three `u32`s (file id, start byte, end byte) and is
//! `Copy`. Line/column information is computed lazily by the [`SourceMap`]
//! only when a diagnostic is rendered, so the hot path (lexing, parsing)
//! never pays for it.

mod render;
mod source_map;
mod span;

pub use render::{render_json, render_text, MAX_EXCERPT_WIDTH};
pub use source_map::{FileId, LineCol, SourceFile, SourceMap};
pub use span::Span;

use serde::Serialize;

/// Severity of a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Note,
    Warning,
    Error,
}

/// Additional label attached to a diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Label {
    pub span: Option<Span>,
    pub message: String,
}

/// A single diagnostic message with optional primary span and notes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub message: String,
    pub span: Option<Span>,
    /// Stable machine-readable code, e.g. `E0001`. Optional.
    pub code: Option<&'static str>,
    pub notes: Vec<Label>,
    /// Finding classification for static analysis: `"confirmed"` (the
    /// problem happens whenever the code is reached) or `"potential"`.
    pub category: Option<&'static str>,
}

impl Diagnostic {
    pub fn new(severity: Severity, message: impl Into<String>) -> Self {
        Self { severity, message: message.into(), span: None, code: None, notes: Vec::new(), category: None }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::new(Severity::Error, message)
    }

    pub fn warning(message: impl Into<String>) -> Self {
        Self::new(Severity::Warning, message)
    }

    #[must_use]
    pub fn with_span(mut self, span: Span) -> Self {
        self.span = Some(span);
        self
    }

    #[must_use]
    pub fn with_code(mut self, code: &'static str) -> Self {
        self.code = Some(code);
        self
    }

    #[must_use]
    pub fn with_category(mut self, category: &'static str) -> Self {
        self.category = Some(category);
        self
    }

    #[must_use]
    pub fn with_note(mut self, span: Option<Span>, message: impl Into<String>) -> Self {
        self.notes.push(Label { span, message: message.into() });
        self
    }
}

/// Collects diagnostics emitted during a compilation.
#[derive(Debug, Default)]
pub struct Diagnostics {
    items: Vec<Diagnostic>,
    errors: usize,
    warnings: usize,
    /// Treat warnings as errors when counting.
    pub warnings_as_errors: bool,
}

impl Diagnostics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn report(&mut self, diag: Diagnostic) {
        match diag.severity {
            Severity::Error => self.errors += 1,
            Severity::Warning => {
                self.warnings += 1;
                if self.warnings_as_errors {
                    self.errors += 1;
                }
            }
            Severity::Note => {}
        }
        self.items.push(diag);
    }

    pub fn error(&mut self, span: Span, message: impl Into<String>) {
        self.report(Diagnostic::error(message).with_span(span));
    }

    pub fn warning(&mut self, span: Span, message: impl Into<String>) {
        self.report(Diagnostic::warning(message).with_span(span));
    }

    pub fn has_errors(&self) -> bool {
        self.errors > 0
    }

    pub fn error_count(&self) -> usize {
        self.errors
    }

    pub fn warning_count(&self) -> usize {
        self.warnings
    }

    pub fn iter(&self) -> impl Iterator<Item = &Diagnostic> {
        self.items.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Drop diagnostics reported after position `len` (speculative analysis).
    pub fn truncate(&mut self, len: usize) {
        if len >= self.items.len() {
            return;
        }
        self.items.truncate(len);
        self.errors = 0;
        self.warnings = 0;
        for d in &self.items {
            match d.severity {
                Severity::Error => self.errors += 1,
                Severity::Warning => {
                    self.warnings += 1;
                    if self.warnings_as_errors {
                        self.errors += 1;
                    }
                }
                Severity::Note => {}
            }
        }
    }

    /// Move all diagnostics out, leaving the collector empty.
    pub fn take(&mut self) -> Vec<Diagnostic> {
        self.errors = 0;
        self.warnings = 0;
        std::mem::take(&mut self.items)
    }
}
