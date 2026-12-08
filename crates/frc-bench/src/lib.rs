//! Benchmark harness: compiles each program with every available compiler,
//! measures compile time (cold and warm), compiler peak memory, binary size
//! and run time of the produced executable, and reports JSON + Markdown.
//!
//! Measurements are wall-clock via `Instant`; peak memory of the compiler
//! process is read from `/usr/bin/time -f %M` when that tool exists.
//! Nothing here is estimated: every number comes from an actual run.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize)]
pub struct CompilerSpec {
    pub name: String,
    pub program: String,
    /// Arguments placed before `<src> -o <out>`.
    pub args: Vec<String>,
    pub version: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Measurement {
    pub compiler: String,
    pub program: String,
    pub opt: String,
    pub compile_ms: Vec<f64>,
    pub compile_ms_min: f64,
    pub compile_ms_median: f64,
    pub compile_peak_rss_kb: Option<u64>,
    pub binary_bytes: u64,
    pub run_ms: Vec<f64>,
    pub run_ms_min: f64,
    pub run_ms_median: f64,
    pub stdout: String,
    pub ok: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub date_utc: String,
    pub host: String,
    pub cpu: String,
    pub runs: usize,
    pub compilers: Vec<CompilerSpec>,
    pub measurements: Vec<Measurement>,
}

fn median(v: &[f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).expect("no NaN"));
    let n = s.len();
    if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Detect a compiler on PATH and record its version line.
pub fn detect(name: &str, program: &str, args: &[&str]) -> Option<CompilerSpec> {
    let out = Command::new(program).arg("--version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let version = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").trim().to_string();
    Some(CompilerSpec { name: name.to_string(), program: program.to_string(), args: args.iter().map(|s| (*s).to_string()).collect(), version })
}

fn has_gnu_time() -> bool {
    Path::new("/usr/bin/time").exists()
}

/// Run `prog args` measuring wall time; optionally peak RSS via GNU time.
fn timed(prog: &str, args: &[String], measure_rss: bool) -> Result<(Duration, Option<u64>, String, String), String> {
    let start = Instant::now();
    let out = if measure_rss && has_gnu_time() {
        Command::new("/usr/bin/time").arg("-f").arg("FRC_RSS=%M").arg(prog).args(args).output()
    } else {
        Command::new(prog).args(args).output()
    }
    .map_err(|e| format!("cannot run {prog}: {e}"))?;
    let elapsed = start.elapsed();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let mut rss = None;
    let mut clean_err = String::new();
    for line in stderr.lines() {
        if let Some(v) = line.strip_prefix("FRC_RSS=") {
            rss = v.trim().parse().ok();
        } else {
            clean_err.push_str(line);
            clean_err.push('\n');
        }
    }
    if !out.status.success() {
        return Err(format!("{prog} exited with {}: {}", out.status, clean_err.trim()));
    }
    Ok((elapsed, rss, String::from_utf8_lossy(&out.stdout).into_owned(), clean_err))
}

/// Benchmark one program with one compiler at one optimization flag.
pub fn measure(c: &CompilerSpec, src: &Path, opt_flag: &str, runs: usize, work: &Path) -> Measurement {
    let stem = src.file_stem().map_or("prog".into(), |s| s.to_string_lossy().into_owned());
    let exe = work.join(format!("{stem}.{}.{}", c.name, opt_flag.trim_start_matches('-')));
    let mut args: Vec<String> = c.args.clone();
    args.push(opt_flag.to_string());
    args.push(src.to_string_lossy().into_owned());
    args.push("-o".into());
    args.push(exe.to_string_lossy().into_owned());
    let mut m = Measurement {
        compiler: c.name.clone(),
        program: stem,
        opt: opt_flag.to_string(),
        compile_ms: Vec::new(),
        compile_ms_min: 0.0,
        compile_ms_median: 0.0,
        compile_peak_rss_kb: None,
        binary_bytes: 0,
        run_ms: Vec::new(),
        run_ms_min: 0.0,
        run_ms_median: 0.0,
        stdout: String::new(),
        ok: false,
        error: None,
    };
    // Compile `runs` times (the first is "cold" w.r.t. the page cache of the
    // compiler binary; all are recorded).
    for i in 0..runs {
        match timed(&c.program, &args, i == 0) {
            Ok((d, rss, _, _)) => {
                m.compile_ms.push(ms(d));
                if rss.is_some() {
                    m.compile_peak_rss_kb = rss;
                }
            }
            Err(e) => {
                m.error = Some(e);
                return m;
            }
        }
    }
    m.compile_ms_min = m.compile_ms.iter().copied().fold(f64::INFINITY, f64::min);
    m.compile_ms_median = median(&m.compile_ms);
    m.binary_bytes = std::fs::metadata(&exe).map(|md| md.len()).unwrap_or(0);
    for _ in 0..runs {
        match timed(&exe.to_string_lossy(), &[], false) {
            Ok((d, _, stdout, _)) => {
                m.run_ms.push(ms(d));
                m.stdout = stdout.trim().to_string();
            }
            Err(e) => {
                m.error = Some(e);
                return m;
            }
        }
    }
    m.run_ms_min = m.run_ms.iter().copied().fold(f64::INFINITY, f64::min);
    m.run_ms_median = median(&m.run_ms);
    m.ok = true;
    m
}

pub fn host_info() -> (String, String) {
    let host = std::fs::read_to_string("/proc/version").map(|s| s.trim().to_string()).unwrap_or_else(|_| std::env::consts::OS.to_string());
    let cpu = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("model name")).map(|l| l.split(':').nth(1).unwrap_or("").trim().to_string()))
        .unwrap_or_else(|| "unknown".into());
    (host, cpu)
}

pub fn utc_date() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = secs / 86400;
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Render the report as a Markdown table (one row per program × compiler).
pub fn markdown(r: &Report) -> String {
    let mut s = String::new();
    s.push_str(&format!("Date: {} · CPU: {} · runs per measurement: {}\n\n", r.date_utc, r.cpu, r.runs));
    s.push_str("Compilers:\n");
    for c in &r.compilers {
        s.push_str(&format!("- `{}`: {} (`{} {}`)\n", c.name, c.version, c.program, c.args.join(" ")));
    }
    s.push_str("\n| program | opt | compiler | compile min / median (ms) | compiler peak RSS (KiB) | binary (bytes) | run min / median (ms) | output |\n");
    s.push_str("|---|---|---|---|---|---|---|---|\n");
    for m in &r.measurements {
        if !m.ok {
            s.push_str(&format!("| {} | {} | {} | failed: {} | | | | |\n", m.program, m.opt, m.compiler, m.error.clone().unwrap_or_default().replace('|', "/").lines().next().unwrap_or("")));
            continue;
        }
        s.push_str(&format!(
            "| {} | {} | {} | {:.1} / {:.1} | {} | {} | {:.1} / {:.1} | `{}` |\n",
            m.program,
            m.opt,
            m.compiler,
            m.compile_ms_min,
            m.compile_ms_median,
            m.compile_peak_rss_kb.map_or("n/a".to_string(), |k| k.to_string()),
            m.binary_bytes,
            m.run_ms_min,
            m.run_ms_median,
            m.stdout.replace('\n', " ")
        ));
    }
    s
}

/// Run the whole suite.
pub fn run_suite(frcc: &Path, backends: &[&str], programs: &[PathBuf], opts: &[&str], compare: &[&str], runs: usize, work: &Path) -> Report {
    let version = Command::new(frcc).arg("--version").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let mut compilers: Vec<CompilerSpec> = backends
        .iter()
        .map(|b| CompilerSpec {
            name: if *b == "cranelift" { "frcc".into() } else { format!("frcc-{b}") },
            program: frcc.to_string_lossy().into_owned(),
            args: vec!["build".into(), "--backend".into(), (*b).to_string()],
            version: version.clone(),
        })
        .collect();
    for c in compare {
        let spec = match *c {
            "gcc" => detect("gcc", "gcc", &["-std=c11", "-w"]),
            "clang" => detect("clang", "clang", &["-std=c11", "-w"]),
            other => detect(other, other, &[]),
        };
        match spec {
            Some(s) => compilers.push(s),
            None => eprintln!("frc-bench: compiler '{c}' not found, skipping"),
        }
    }
    let (host, cpu) = host_info();
    let mut measurements = Vec::new();
    for p in programs {
        for opt in opts {
            for c in &compilers {
                measurements.push(measure(c, p, opt, runs, work));
            }
        }
    }
    Report { date_utc: utc_date(), host, cpu, runs, compilers, measurements }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_and_date() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
        assert_eq!(median(&[]), 0.0);
        assert_eq!(utc_date().len(), 10);
    }
}
