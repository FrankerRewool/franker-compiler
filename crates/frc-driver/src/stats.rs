//! Measured compilation statistics.

use frc_codegen::Target;
use frc_optimizer::OptLevel;
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub struct PhaseTimer(Instant);

impl PhaseTimer {
    pub fn start() -> Self {
        Self(Instant::now())
    }

    pub fn stop(self) -> Duration {
        self.0.elapsed()
    }
}

fn ser_ms<S: serde::Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_f64(d.as_secs_f64() * 1000.0)
}

/// Wall-clock time per phase, in milliseconds when serialized.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PhaseTimes {
    #[serde(serialize_with = "ser_ms")]
    pub preprocess: Duration,
    #[serde(serialize_with = "ser_ms")]
    pub parse: Duration,
    #[serde(serialize_with = "ser_ms")]
    pub sema: Duration,
    #[serde(serialize_with = "ser_ms")]
    pub irgen: Duration,
    #[serde(serialize_with = "ser_ms")]
    pub verify: Duration,
    #[serde(serialize_with = "ser_ms")]
    pub optimize: Duration,
    #[serde(serialize_with = "ser_ms")]
    pub frontend_total: Duration,
    #[serde(serialize_with = "ser_ms")]
    pub codegen: Duration,
    #[serde(serialize_with = "ser_ms")]
    pub link: Duration,
    #[serde(serialize_with = "ser_ms")]
    pub total: Duration,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompileStats {
    pub input: String,
    pub opt_level: String,
    pub target: String,
    pub backend: String,
    /// Why `--backend auto` did not use franker-native, if it did not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend_fallback: Option<String>,
    #[serde(skip)]
    pub backend_fallback_internal: bool,
    pub source_bytes: usize,
    pub tokens: usize,
    pub external_declarations: usize,
    pub functions: usize,
    pub blocks_before_opt: usize,
    pub blocks_after_opt: usize,
    pub instructions_before_opt: usize,
    pub instructions_after_opt: usize,
    pub passes: Vec<String>,
    pub pass_runs: usize,
    pub object_bytes: usize,
    /// How the object cache was involved: `off` (no `--incremental`),
    /// `miss` (compiled and stored), `direct` (reused without
    /// preprocessing), `preprocessed` (reused after preprocessing) or
    /// `uncacheable` (compiled; the result depends on the clock). After a
    /// hit the counts above are those recorded when the object was
    /// compiled and the phase times are zero.
    pub cache: String,
    /// Threads that ran optimizer passes for this unit (1 = only the
    /// thread that compiled the unit). Depends on what else was running;
    /// the result does not depend on it.
    pub optimize_threads: usize,
    /// Threads that generated function code for this unit (1 = only the
    /// thread that compiled the unit). Depends on what else was running;
    /// the object does not depend on it.
    pub codegen_threads: usize,
    pub times_ms: PhaseTimes,
    /// Peak resident set size of this process in kilobytes (Linux only).
    pub peak_rss_kb: Option<u64>,
    #[serde(skip)]
    pub asm: Option<String>,
    /// Time per optimizer pass, summed over functions and threads (only
    /// with [`crate::Options::time_passes`]).
    #[serde(skip)]
    pub pass_times: Vec<(String, Duration)>,
    /// Optimizer time per defined function, module order.
    #[serde(skip)]
    pub optimize_function_times: Vec<(String, Duration)>,
    /// Code generation time per defined function, module order.
    #[serde(skip)]
    pub codegen_function_times: Vec<(String, Duration)>,
    #[serde(skip)]
    pub times: PhaseTimes,
}

impl CompileStats {
    pub fn new(input: String, opt: OptLevel, target: &Target) -> Self {
        Self {
            input,
            opt_level: opt.name().to_string(),
            target: target.name(),
            backend: String::new(),
            backend_fallback: None,
            backend_fallback_internal: false,
            source_bytes: 0,
            tokens: 0,
            external_declarations: 0,
            functions: 0,
            blocks_before_opt: 0,
            blocks_after_opt: 0,
            instructions_before_opt: 0,
            instructions_after_opt: 0,
            passes: Vec::new(),
            pass_runs: 0,
            object_bytes: 0,
            cache: "off".to_string(),
            optimize_threads: 1,
            codegen_threads: 1,
            times_ms: PhaseTimes::default(),
            peak_rss_kb: None,
            asm: None,
            pass_times: Vec::new(),
            optimize_function_times: Vec::new(),
            codegen_function_times: Vec::new(),
            times: PhaseTimes::default(),
        }
    }

    /// Finalize derived fields before printing.
    pub fn finish(&mut self) {
        self.times_ms = self.times.clone();
        self.peak_rss_kb = peak_rss_kb();
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("stats serialize")
    }

    pub fn to_text(&self) -> String {
        let ms = |d: Duration| format!("{:>9.3} ms", d.as_secs_f64() * 1000.0);
        let mut s = String::new();
        s.push_str(&format!("Compilation statistics for {}\n", self.input));
        s.push_str(&format!("  target / backend / level : {} / {} / {}\n", self.target, self.backend, self.opt_level));
        if let Some(why) = &self.backend_fallback {
            s.push_str(&format!("  backend fallback         : {why}\n"));
        }
        s.push_str(&format!("  source bytes             : {}\n", self.source_bytes));
        s.push_str(&format!("  tokens (after cpp)       : {}\n", self.tokens));
        s.push_str(&format!("  external declarations    : {}\n", self.external_declarations));
        s.push_str(&format!("  functions lowered        : {}\n", self.functions));
        s.push_str(&format!("  FIR blocks before/after  : {} / {}\n", self.blocks_before_opt, self.blocks_after_opt));
        s.push_str(&format!("  FIR insts  before/after  : {} / {}\n", self.instructions_before_opt, self.instructions_after_opt));
        s.push_str(&format!("  passes                   : {} ({} runs)\n", if self.passes.is_empty() { "none".to_string() } else { self.passes.join(", ") }, self.pass_runs));
        s.push_str(&format!("  object bytes             : {}\n", self.object_bytes));
        if self.cache != "off" {
            s.push_str(&format!("  object cache             : {}\n", self.cache));
        }
        s.push_str("  time\n");
        s.push_str(&format!("    preprocess + lex       : {}\n", ms(self.times.preprocess)));
        s.push_str(&format!("    parse                  : {}\n", ms(self.times.parse)));
        s.push_str(&format!("    semantic analysis      : {}\n", ms(self.times.sema)));
        s.push_str(&format!("    IR generation          : {}\n", ms(self.times.irgen)));
        s.push_str(&format!("    IR verification        : {}\n", ms(self.times.verify)));
        s.push_str(&format!("    optimization           : {} ({} thread{})\n", ms(self.times.optimize), self.optimize_threads, if self.optimize_threads == 1 { "" } else { "s" }));
        s.push_str(&format!("    code generation        : {} ({} thread{})\n", ms(self.times.codegen), self.codegen_threads, if self.codegen_threads == 1 { "" } else { "s" }));
        s.push_str(&format!("    link                   : {}\n", ms(self.times.link)));
        s.push_str(&format!("    total                  : {}\n", ms(self.times.total)));
        if let Some(rss) = self.peak_rss_kb {
            s.push_str(&format!("  peak RSS                 : {} KiB\n", rss));
        }
        s
    }
}

/// Peak RSS (VmHWM) of the current process from /proc, in KiB.
pub fn peak_rss_kb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status.lines().find_map(|l| l.strip_prefix("VmHWM:")).and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
}
