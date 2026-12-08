//! Linking via the system C compiler driver.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct LinkOptions {
    /// Linker driver executable (default: `$CC`, then `cc`).
    pub linker: Option<String>,
    pub libs: Vec<String>,
    pub lib_dirs: Vec<PathBuf>,
    pub static_link: bool,
    pub extra_args: Vec<String>,
    /// Link the C math library (default on; harmless when unused).
    pub link_math: bool,
}

impl LinkOptions {
    pub fn new() -> Self {
        Self { link_math: true, ..Default::default() }
    }
}

#[derive(Debug, Clone)]
pub struct LinkStats {
    pub elapsed: Duration,
    pub command: String,
}

#[derive(Debug, Clone)]
pub struct LinkError {
    pub message: String,
    pub command: String,
    pub stderr: String,
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)?;
        if !self.stderr.trim().is_empty() {
            write!(f, "\n{}", self.stderr.trim_end())?;
        }
        Ok(())
    }
}

impl std::error::Error for LinkError {}

/// The linker driver that would be used.
pub fn linker_program(opts: &LinkOptions) -> String {
    opts.linker.clone().or_else(|| std::env::var("CC").ok()).unwrap_or_else(|| "cc".to_string())
}

/// Is a linker driver available on this system?
pub fn linker_available(opts: &LinkOptions) -> Option<String> {
    let prog = linker_program(opts);
    let out = Command::new(&prog).arg("--version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).lines().next().map(|l| format!("{prog}: {l}"))
}

/// Link object files into an executable at `output`.
pub fn link_executable(objects: &[PathBuf], output: &Path, opts: &LinkOptions) -> Result<LinkStats, LinkError> {
    let start = Instant::now();
    let prog = linker_program(opts);
    let mut cmd = Command::new(&prog);
    cmd.arg("-o").arg(output);
    for o in objects {
        cmd.arg(o);
    }
    for d in &opts.lib_dirs {
        cmd.arg(format!("-L{}", d.display()));
    }
    for l in &opts.libs {
        cmd.arg(format!("-l{l}"));
    }
    if opts.link_math {
        cmd.arg("-lm");
    }
    if opts.static_link {
        cmd.arg("-static");
    }
    for a in &opts.extra_args {
        cmd.arg(a);
    }
    let command = format!("{prog} {}", cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" "));
    let out = cmd.output().map_err(|e| LinkError { message: format!("failed to run linker '{prog}': {e}"), command: command.clone(), stderr: String::new() })?;
    if !out.status.success() {
        return Err(LinkError {
            message: format!("linker '{prog}' failed with {}", out.status),
            command,
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(LinkStats { elapsed: start.elapsed(), command })
}
