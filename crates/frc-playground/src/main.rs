//! `frc-playground`: a single-binary local web UI for frcc.
//!
//! Serves one HTML page and a `POST /api/compile` endpoint that runs the
//! full pipeline on the submitted source, returning diagnostics, FIR, the
//! machine-code listing, statistics and (optionally) the program's output.
//! Binds to 127.0.0.1 only: it compiles and executes arbitrary C on this
//! machine, so it is a development tool, not something to expose.
//!
//! The HTTP handling is deliberately minimal (std only, no framework).

use frc_diagnostics::{Diagnostics, SourceMap};
use frc_driver::{compile_to_object, render_diagnostics, Options};
use frc_optimizer::OptLevel;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PAGE: &str = include_str!("../static/index.html");

#[derive(Deserialize)]
struct CompileRequest {
    source: String,
    #[serde(default = "default_opt")]
    opt: String,
    #[serde(default)]
    run: bool,
    #[serde(default)]
    stdin: String,
}

fn default_opt() -> String {
    "0".into()
}

#[derive(Serialize, Default)]
struct CompileResponse {
    ok: bool,
    diagnostics: String,
    ir: String,
    asm: String,
    stats: Option<serde_json::Value>,
    run: Option<RunResult>,
    error: Option<String>,
}

#[derive(Serialize)]
struct RunResult {
    stdout: String,
    stderr: String,
    exit_code: Option<i32>,
    timed_out: bool,
    elapsed_ms: f64,
}

fn main() {
    let port: u16 = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(8787);
    let addr = format!("127.0.0.1:{port}");
    let listener = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("frc-playground: cannot bind {addr}: {e}");
            std::process::exit(3);
        }
    };
    println!("frc-playground listening on http://{addr}  (Ctrl-C to stop)");
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                std::thread::spawn(move || {
                    if let Err(e) = handle(s) {
                        eprintln!("frc-playground: connection error: {e}");
                    }
                });
            }
            Err(e) => eprintln!("frc-playground: accept failed: {e}"),
        }
    }
}

fn handle(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line == "\r\n" || line == "\n" || line.is_empty() {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length.min(4 << 20)];
    reader.read_exact(&mut body)?;

    let (status, ctype, out): (&str, &str, Vec<u8>) = match (method.as_str(), path.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => ("200 OK", "text/html; charset=utf-8", PAGE.as_bytes().to_vec()),
        ("GET", "/api/info") => {
            let include = frc_driver::find_include_dir();
            let v = serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "target": frc_codegen::Target::host().name(),
                "include_dir": include.map(|p| p.display().to_string()),
            });
            ("200 OK", "application/json", v.to_string().into_bytes())
        }
        ("POST", "/api/compile") => {
            let resp = match serde_json::from_slice::<CompileRequest>(&body) {
                Ok(req) => compile(&req),
                Err(e) => CompileResponse { error: Some(format!("bad request: {e}")), ..Default::default() },
            };
            ("200 OK", "application/json", serde_json::to_vec(&resp).expect("serialize").into_iter().collect())
        }
        _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
    };
    write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", out.len())?;
    stream.write_all(&out)?;
    stream.flush()
}

/// Compile on a thread with the compiler's stack size: a connection
/// thread has the default 2 MiB, which deeply nested (but accepted) user
/// input can exceed.
fn compile(req: &CompileRequest) -> CompileResponse {
    match frc_driver::parallel::run_on_compiler_stack(|| compile_on_this_thread(req)) {
        Ok(Ok(resp)) => resp,
        Ok(Err(_)) => CompileResponse { error: Some("internal compiler error (this is a bug in frcc; please report it)".to_string()), ..CompileResponse::default() },
        Err(e) => CompileResponse { error: Some(format!("cannot start a compiler thread: {e}")), ..CompileResponse::default() },
    }
}

fn compile_on_this_thread(req: &CompileRequest) -> CompileResponse {
    let mut resp = CompileResponse::default();
    let Some(opt_level) = OptLevel::parse(&req.opt) else {
        resp.error = Some(format!("invalid optimization level '{}'", req.opt));
        return resp;
    };
    let dir = std::env::temp_dir().join(format!("frc-playground-{}-{:?}", std::process::id(), std::thread::current().id()));
    if let Err(e) = std::fs::create_dir_all(&dir) {
        resp.error = Some(format!("cannot create temp dir: {e}"));
        return resp;
    }
    let src = dir.join("playground.c");
    if let Err(e) = std::fs::write(&src, &req.source) {
        resp.error = Some(e.to_string());
        return resp;
    }
    let opts = Options { opt_level, want_asm: true, verify_ir: true, ..Options::default() };
    let mut sm = SourceMap::new();
    let mut diags = Diagnostics::new();
    let result = compile_to_object(&src, &opts, &mut sm, &mut diags);
    // Show `playground.c:line:col` rather than the temporary directory.
    resp.diagnostics = render_diagnostics(&diags, &sm, false, false, false).replace(&format!("{}/", dir.display()), "");
    match result {
        Ok((obj, module, mut stats)) => {
            resp.ir = frc_ir::printer::print_module(&module);
            resp.asm = stats.asm.take().unwrap_or_default();
            stats.finish();
            resp.stats = serde_json::to_value(&stats).ok();
            resp.ok = true;
            if req.run {
                resp.run = Some(link_and_run(&dir, &obj.bytes, &req.stdin));
            }
        }
        Err(e) => {
            if !matches!(e, frc_driver::CompileError::Diagnostics) {
                resp.error = Some(e.to_string());
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    resp
}

fn link_and_run(dir: &std::path::Path, object: &[u8], stdin: &str) -> RunResult {
    let fail = |msg: String| RunResult { stdout: String::new(), stderr: msg, exit_code: None, timed_out: false, elapsed_ms: 0.0 };
    let obj: PathBuf = dir.join("playground.o");
    let exe = dir.join("playground");
    if let Err(e) = std::fs::write(&obj, object) {
        return fail(e.to_string());
    }
    if let Err(e) = frc_codegen::link::link_executable(&[obj], &exe, &frc_codegen::link::LinkOptions::new()) {
        return fail(format!("link failed: {e}"));
    }
    let start = Instant::now();
    let mut child = match Command::new(&exe).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => return fail(format!("cannot run program: {e}")),
    };
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(stdin.as_bytes());
    }
    // Wait with a 5 s timeout, then kill.
    let timeout = Duration::from_secs(5);
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return fail(format!("wait failed: {e}")),
        }
    }
    let out = match child.wait_with_output() {
        Ok(o) => o,
        Err(e) => return fail(format!("wait failed: {e}")),
    };
    let cap = |b: &[u8]| {
        let s = String::from_utf8_lossy(b);
        if s.len() > 64 * 1024 {
            format!("{}…\n[output truncated]", &s[..64 * 1024])
        } else {
            s.into_owned()
        }
    };
    RunResult {
        stdout: cap(&out.stdout),
        stderr: cap(&out.stderr),
        exit_code: out.status.code(),
        timed_out,
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
    }
}
