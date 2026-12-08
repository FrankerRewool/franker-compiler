//! Incremental compilation: translation units are compiled through a
//! content-addressed object cache (`frc-incremental`).
//!
//! A unit is looked up twice:
//!
//! 1. **Directly**, without running any compiler phase. The manifest of
//!    (configuration, source file content) lists the dependency sets seen
//!    before: the headers that were read with the fingerprints of their
//!    content, and the paths the preprocessor looked for and did not find.
//!    If one set still holds (every header has the same content, every
//!    missing path is still missing), the result recorded for it is
//!    reused.
//! 2. **By the preprocessed content.** The unit is preprocessed (that
//!    reads the real files, whatever changed) and the cache is asked for
//!    the token stream. A hit here survives changes that do not reach the
//!    compiler proper: comments, formatting, an unused macro, a touched
//!    header.
//!
//! What makes a result reusable ([`config_key`], [`compile_unit`]):
//!
//! * the compiler (version, size and modification time of the executable,
//!   the instruction-set settings Cranelift detected on this machine);
//! * every option that changes the object, the diagnostics or whether the
//!   unit compiles at all (optimization level, target, backend, PIC,
//!   verification, warning options, macros, include directories, the path
//!   of the source as given, how diagnostics are rendered);
//! * the tokens of the preprocessed unit.
//!
//! Diagnostics are part of the result: a unit that compiled with warnings
//! prints the same warnings when it is taken from the cache. Because the
//! text of a diagnostic shows source lines, such a result is only reused
//! when every source file is byte-identical; a result without diagnostics
//! is reused for any source that preprocesses to the same tokens.
//!
//! Never cached: units that fail to compile, units that expand `__DATE__`
//! or `__TIME__`, and units one of whose files changed while it was read.

use crate::stats::{CompileStats, PhaseTimer};
use crate::{codegen, compile_preprocessed, preprocess_unit, read_source, render_diagnostics, summary_line, BackendKind, CompileError, Options};
use frc_diagnostics::{Diagnostics, SourceMap};
use frc_incremental::{hash_bytes, Candidate, Dependency, Entry, Key, KeyBuilder, Lookup};
pub use frc_incremental::{Cache, Counters};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// How the diagnostics and driver messages of a unit are rendered. Part
/// of the cache key, because the rendered text is stored with the object.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Render {
    /// JSON lines instead of text.
    pub json: bool,
    /// ANSI colors in text.
    pub color: bool,
    /// Include informational driver messages (backend fallback).
    pub verbose: bool,
}

/// Everything one translation unit produced: the object (or why there is
/// none) and what has to be printed for it.
#[derive(Debug)]
pub struct UnitOutput {
    pub object: Result<(Vec<u8>, CompileStats), CompileError>,
    /// Rendered diagnostics.
    pub diag_text: String,
    /// "N warnings generated." line.
    pub summary: Option<String>,
    /// Driver messages about this unit (backend fallback), one per line.
    pub notes: String,
}

/// An open cache together with the identity of this compiler on this
/// machine. Create once per build.
#[derive(Debug, Clone)]
pub struct ObjectCache {
    cache: Cache,
    identity: String,
}

impl ObjectCache {
    /// Open the cache in `root` for objects of `target`.
    ///
    /// # Errors
    /// The directory cannot be created, or the compiler cannot identify
    /// itself (its executable cannot be examined): then nothing may be
    /// cached, because a rebuilt compiler could not be told apart.
    pub fn open(root: &Path, target: &frc_codegen::Target) -> Result<Self, String> {
        let identity = compiler_identity(target)?;
        let cache = Cache::open(root).map_err(|e| format!("cannot use the cache directory '{}': {e}", root.display()))?;
        Ok(Self { cache, identity })
    }

    /// The same cache for a compiler that calls itself `identity` (tests
    /// use this to play a different compiler).
    #[must_use]
    pub fn with_identity(mut self, identity: impl Into<String>) -> Self {
        self.identity = identity.into();
        self
    }

    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }
}

/// What distinguishes this compiler from every other build of it, and the
/// code it generates here from the code it generates on another machine.
fn compiler_identity(target: &frc_codegen::Target) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate the compiler executable: {e}"))?;
    let meta = std::fs::metadata(&exe).map_err(|e| format!("cannot examine '{}': {e}", exe.display()))?;
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    // Cranelift's settings for the target; for the host they come from
    // the CPU. Targets Cranelift does not know have no Cranelift objects.
    let isa = frc_backend_cranelift::isa_fingerprint(target).unwrap_or_else(|_| "no cranelift isa".to_string());
    Ok(format!("frcc {} size {} mtime {modified} isa {isa}", env!("CARGO_PKG_VERSION"), meta.len()))
}

/// The key of everything that is not the content of the unit.
fn config_key(identity: &str, input: &Path, opts: &Options, render: Render) -> Key {
    let mut k = KeyBuilder::new("frcc configuration");
    k.str(identity).path(input).str(opts.opt_level.name()).str(&opts.target.name());
    k.u64(match opts.backend {
        BackendKind::Cranelift => 0,
        BackendKind::Native => 1,
        BackendKind::Auto => 2,
    });
    k.bool(opts.pic).bool(opts.shared_pic).bool(opts.verify_ir).bool(opts.warnings_as_errors).bool(opts.suppress_warnings);
    k.bool(opts.avx2);
    k.bool(opts.lints.unused).bool(opts.lints.conversions);
    // Passes left out through the environment (optimizer and backend)
    // change the code; the set of names counts, not how it is written.
    let mut disabled: Vec<String> = std::env::var("FRCC_DISABLE_PASSES").unwrap_or_default().split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    disabled.sort();
    disabled.dedup();
    k.u64(disabled.len() as u64);
    for p in &disabled {
        k.str(p);
    }
    k.u64(opts.defines.len() as u64);
    for (name, value) in &opts.defines {
        k.str(name).str(value);
    }
    k.u64(opts.undefines.len() as u64);
    for name in &opts.undefines {
        k.str(name);
    }
    k.u64(opts.include_dirs.len() as u64);
    for dir in &opts.include_dirs {
        k.path(dir);
    }
    k.bool(opts.system_include_dir.is_some());
    if let Some(dir) = &opts.system_include_dir {
        k.path(dir);
    }
    k.u64(opts.host_include_dirs.len() as u64);
    for dir in &opts.host_include_dirs {
        k.path(dir);
    }
    k.bool(render.json).bool(render.color).bool(render.verbose);
    k.finish()
}

/// The counts of [`CompileStats`] that are stored with an object.
#[derive(Debug, Serialize, Deserialize)]
struct StoredStats {
    backend: String,
    backend_fallback: Option<String>,
    backend_fallback_internal: bool,
    tokens: usize,
    external_declarations: usize,
    functions: usize,
    blocks_before_opt: usize,
    blocks_after_opt: usize,
    instructions_before_opt: usize,
    instructions_after_opt: usize,
    passes: Vec<String>,
    pass_runs: usize,
}

fn to_entry(object: &[u8], stats: &CompileStats, out: &UnitOutput) -> Entry {
    let stored = StoredStats {
        backend: stats.backend.clone(),
        backend_fallback: stats.backend_fallback.clone(),
        backend_fallback_internal: stats.backend_fallback_internal,
        tokens: stats.tokens,
        external_declarations: stats.external_declarations,
        functions: stats.functions,
        blocks_before_opt: stats.blocks_before_opt,
        blocks_after_opt: stats.blocks_after_opt,
        instructions_before_opt: stats.instructions_before_opt,
        instructions_after_opt: stats.instructions_after_opt,
        passes: stats.passes.clone(),
        pass_runs: stats.pass_runs,
    };
    Entry {
        object: object.to_vec(),
        fields: vec![
            out.diag_text.clone(),
            if out.summary.is_some() { "1" } else { "0" }.to_string(),
            out.summary.clone().unwrap_or_default(),
            out.notes.clone(),
            serde_json::to_string(&stored).expect("stats serialize"),
        ],
    }
}

/// The output of a unit taken from the cache; `None` when the entry is
/// not one this compiler wrote.
fn replay(entry: Entry, input: &Path, opts: &Options, source_bytes: usize, how: &str, started: PhaseTimer) -> Option<UnitOutput> {
    let [diag_text, has_summary, summary, notes, stats]: [String; 5] = entry.fields.try_into().ok()?;
    let stored: StoredStats = serde_json::from_str(&stats).ok()?;
    let summary = match has_summary.as_str() {
        "1" => Some(summary),
        "0" => None,
        _ => return None,
    };
    let mut st = CompileStats::new(input.display().to_string(), opts.opt_level, &opts.target);
    st.source_bytes = source_bytes;
    st.backend = stored.backend;
    st.backend_fallback = stored.backend_fallback;
    st.backend_fallback_internal = stored.backend_fallback_internal;
    st.tokens = stored.tokens;
    st.external_declarations = stored.external_declarations;
    st.functions = stored.functions;
    st.blocks_before_opt = stored.blocks_before_opt;
    st.blocks_after_opt = stored.blocks_after_opt;
    st.instructions_before_opt = stored.instructions_before_opt;
    st.instructions_after_opt = stored.instructions_after_opt;
    st.passes = stored.passes;
    st.pass_runs = stored.pass_runs;
    st.object_bytes = entry.object.len();
    st.cache = how.to_string();
    st.times.total = started.stop();
    Some(UnitOutput { object: Ok((entry.object, st)), diag_text, summary, notes })
}

/// Turn the result of compiling a unit into what is printed for it.
fn finish(input: &Path, opts: &Options, render: Render, r: Result<(Vec<u8>, CompileStats), CompileError>, sm: &SourceMap, diags: &Diagnostics) -> UnitOutput {
    let diag_text = render_diagnostics(diags, sm, render.json, render.color, opts.suppress_warnings);
    let summary = if opts.suppress_warnings && diags.error_count() == 0 { None } else { summary_line(diags) };
    let mut notes = String::new();
    if let Ok((_, st)) = &r {
        if st.backend_fallback_internal {
            notes = format!("frcc: warning: {}: {}; used cranelift instead (please report this)\n", input.display(), st.backend_fallback.as_deref().unwrap_or(""));
        } else if let Some(why) = &st.backend_fallback {
            if render.verbose {
                notes = format!("frcc: {}: {why}; using cranelift\n", input.display());
            }
        }
    }
    UnitOutput { object: r, diag_text, summary, notes }
}

/// Compile a preprocessed unit to an object.
fn compile_rest(pre: crate::Preprocessed, input: &Path, opts: &Options, sm: &mut SourceMap, diags: &mut Diagnostics) -> Result<(Vec<u8>, CompileStats), CompileError> {
    let fe = compile_preprocessed(pre, input, opts, sm, diags)?;
    let mut stats = fe.stats;
    let obj = codegen(&fe.module, opts, &mut stats)?;
    stats.times.total = stats.times.frontend_total + stats.times.codegen;
    Ok((obj.bytes, stats))
}

/// Fingerprint of the preprocessed unit: kind and text of every token.
/// The phases after preprocessing see nothing else of a token (its
/// position only appears in diagnostics, and a result with diagnostics is
/// keyed by the exact sources as well).
fn tokens_key(tokens: &[frc_lexer::Token], sm: &SourceMap) -> Key {
    use frc_lexer::TokenKind as K;
    let mut h = frc_incremental::sha256::Sha256::new();
    for t in tokens {
        // Keywords and punctuators are told apart by their text.
        let kind: u8 = match t.kind {
            K::Ident => 0,
            K::Keyword(_) => 1,
            K::IntLit => 2,
            K::FloatLit => 3,
            K::CharLit => 4,
            K::StrLit => 5,
            K::Punct(_) => 6,
            K::Newline => 7,
            K::Unknown => 8,
            K::Eof => 9,
        };
        let text = frc_lexer::Lexer::text(sm.source(t.span.file), t.span);
        h.update(&[kind]);
        h.update(&(text.len() as u32).to_le_bytes());
        h.update(text.as_bytes());
    }
    Key(h.finish())
}

/// Fingerprint of an included file: its content and the file it really
/// is (`#pragma once` identifies files by their canonical path, so a
/// header that becomes a symbolic link to another one changes the result
/// although no content changed).
fn dependency_hash(path: &Path, content: &[u8]) -> Key {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    KeyBuilder::new("frcc dependency").bytes(content).path(&canonical).finish()
}

/// Is every file of the dependency set as it was, and is every path that
/// was looked for in vain still missing?
fn still_holds(c: &Candidate) -> bool {
    c.files.iter().all(|d| std::fs::read(&d.path).is_ok_and(|bytes| dependency_hash(&d.path, &bytes) == d.hash)) && c.missing.iter().all(|p| !p.is_file())
}

/// Compile one translation unit, through `cache` when there is one.
///
/// With a cache, the output (object, diagnostics text, summary, notes) is
/// the same as without, whether the unit was compiled or taken from the
/// cache; only [`CompileStats::cache`] and the times differ. The returned
/// counters say what happened, for [`Cache::record`].
pub fn compile_unit(input: &Path, opts: &Options, render: Render, cache: Option<&ObjectCache>) -> (UnitOutput, Counters) {
    let mut counters = Counters::default();
    let uncached = |how: Option<&str>| {
        let mut sm = SourceMap::new();
        let mut diags = Diagnostics::new();
        let r = read_source(input).and_then(|src| preprocess_unit(input, src, opts, &mut sm, &mut diags)).and_then(|pre| compile_rest(pre, input, opts, &mut sm, &mut diags));
        let mut out = finish(input, opts, render, r, &sm, &diags);
        if let (Some(how), Ok((_, st))) = (how, &mut out.object) {
            st.cache = how.to_string();
        }
        out
    };
    // A listing is not stored, so a compilation that wants one is not
    // served from the cache.
    let Some(oc) = cache.filter(|_| !opts.want_asm) else { return (uncached(None), counters) };
    let started = PhaseTimer::start();
    // An unreadable source is reported by the regular path.
    let Ok(src) = read_source(input) else { return (uncached(None), counters) };
    let cache = &oc.cache;
    let config = config_key(&oc.identity, input, opts, render);
    let source_hash = hash_bytes(src.as_bytes());
    let manifest = KeyBuilder::new("frcc manifest").key(&config).key(&source_hash).finish();

    // 1. Direct: a dependency set recorded for this source still holds.
    for candidate in cache.candidates(&manifest) {
        if !still_holds(&candidate) {
            continue;
        }
        match cache.get(&candidate.result) {
            Lookup::Hit(entry) => match replay(entry, input, opts, src.len(), "direct", started) {
                Some(out) => {
                    counters.direct_hits += 1;
                    return (out, counters);
                }
                None => counters.corrupt += 1,
            },
            Lookup::Corrupt => counters.corrupt += 1,
            Lookup::Miss => {}
        }
    }

    // 2. Preprocess, then look the tokens up.
    let source_bytes = src.len();
    let mut sm = SourceMap::new();
    let mut diags = Diagnostics::new();
    let pre = match preprocess_unit(input, src, opts, &mut sm, &mut diags) {
        Ok(pre) => pre,
        Err(e) => return (finish(input, opts, render, Err(e), &sm, &diags), counters),
    };
    let deps = pre.dependencies.clone();
    if deps.time_dependent || deps.changed_while_reading || deps.files.iter().any(|(_, content)| content.is_none()) {
        counters.uncacheable += 1;
        let r = compile_rest(pre, input, opts, &mut sm, &mut diags);
        let mut out = finish(input, opts, render, r, &sm, &diags);
        if let Ok((_, st)) = &mut out.object {
            st.cache = "uncacheable".to_string();
        }
        return (out, counters);
    }
    let files: Vec<Dependency> = deps.files.iter().map(|(path, content)| Dependency { path: path.clone(), hash: dependency_hash(path, sm.source(content.expect("checked above")).as_bytes()) }).collect();
    let tokens = tokens_key(&pre.tokens, &sm);
    // A result without diagnostics depends on the tokens alone.
    let clean_key = KeyBuilder::new("frcc object").key(&config).key(&tokens).finish();
    // A result with diagnostics shows source lines: it also depends on
    // every byte of every file.
    let mut sources = KeyBuilder::new("frcc sources");
    sources.key(&source_hash).u64(files.len() as u64);
    for d in &files {
        sources.path(&d.path).key(&d.hash);
    }
    let exact_key = KeyBuilder::new("frcc object with diagnostics").key(&config).key(&tokens).key(&sources.finish()).finish();
    // Diagnostics of the preprocessor are not in the tokens: when there
    // are any, only a result for exactly these sources will do.
    let quiet_so_far = render_diagnostics(&diags, &sm, render.json, render.color, opts.suppress_warnings).is_empty();
    let lookups: &[Key] = if quiet_so_far { &[clean_key, exact_key] } else { &[exact_key] };
    for key in lookups {
        match cache.get(key) {
            Lookup::Hit(entry) => match replay(entry, input, opts, source_bytes, "preprocessed", started) {
                Some(out) => {
                    counters.preprocessed_hits += 1;
                    // Next time these sources are found directly.
                    let _ = cache.add_candidate(&manifest, Candidate { result: *key, files, missing: deps.missing });
                    return (out, counters);
                }
                None => counters.corrupt += 1,
            },
            Lookup::Corrupt => counters.corrupt += 1,
            Lookup::Miss => {}
        }
    }

    // 3. Compile, and store the result if there is one.
    counters.misses += 1;
    let r = compile_rest(pre, input, opts, &mut sm, &mut diags);
    let mut out = finish(input, opts, render, r, &sm, &diags);
    if let Ok((_, st)) = &mut out.object {
        st.cache = "miss".to_string();
    }
    if let Ok((object, st)) = &out.object {
        let clean = out.diag_text.is_empty() && out.summary.is_none() && out.notes.is_empty();
        let key = if clean { clean_key } else { exact_key };
        // A cache that cannot be written to (full disk, read-only) is not
        // a reason to fail the build.
        if cache.put(&key, &to_entry(object, st, &out)).is_ok() {
            counters.stored += 1;
            let _ = cache.add_candidate(&manifest, Candidate { result: key, files, missing: deps.missing });
        }
    }
    (out, counters)
}
