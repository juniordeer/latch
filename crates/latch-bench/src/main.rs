//! Latch benchmark harness.
//!
//! `latch-bench run` drives the real Latch app (automation JSONL protocol over
//! stdin/stdout) against the two native fixture apps, measures wall-clock time
//! to preview, samples process RSS, verifies fixture state after every task,
//! and writes a machine-readable result JSON.
//!
//! `latch-bench report` renders one or more result JSON files as Markdown.
//! `latch-bench gate` applies the pre-registered vision ship criteria.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::{Args as ClapArgs, Parser, Subcommand};
use latch_core::config::{AllowedApp, Config, VisionMode};
use latch_core::metrics::{format_bytes, ratio, summarize_ms, TimingSummary};
use latch_core::VisionModel;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Parser)]
#[command(
    name = "latch-bench",
    version,
    about = "Latch benchmark runner and report generator"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Validate the task manifest without touching macOS.
    Verify(VerifyArgs),
    /// Run the 20 tasks against the real app + fixtures (macOS, fixtures running).
    Run(RunArgs),
    /// Render result JSON files as a Markdown report.
    Report(ReportArgs),
    /// Decide whether vision may ship, per pre-registered criteria.
    Gate(GateArgs),
}

#[derive(ClapArgs)]
struct VerifyArgs {
    #[arg(long, default_value = "benchmarks/tasks.json")]
    tasks: PathBuf,
}

#[derive(ClapArgs)]
struct RunArgs {
    #[arg(long, default_value = "benchmarks/tasks.json")]
    tasks: PathBuf,
    #[arg(long, value_parser = ["ax", "ax+vision"])]
    mode: String,
    #[arg(long)]
    model: Option<String>,
    #[arg(long, default_value = "dist/Latch.app/Contents/MacOS/latch-app")]
    app: PathBuf,
    /// .app bundle whose size is reported (defaults to the app's enclosing .app)
    #[arg(long)]
    app_bundle: Option<PathBuf>,
    /// Loopback-only local llama-server origin (required for ax+vision)
    #[arg(long)]
    vision_url: Option<String>,
    /// PID of the local llama-server, sampled for peak RSS
    #[arg(long)]
    model_server_pid: Option<u32>,
    /// Directory or file whose size is reported as the vision model size
    #[arg(long)]
    model_size_path: Option<PathBuf>,
    #[arg(long)]
    out: PathBuf,
    #[arg(long, default_value_t = 120_000)]
    timeout_ms: u64,
    #[arg(long, default_value_t = 120)]
    settle_ms: u64,
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    warmup: bool,
}

#[derive(ClapArgs)]
struct ReportArgs {
    #[arg(long, required = true)]
    results: Vec<PathBuf>,
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(ClapArgs)]
struct GateArgs {
    #[arg(long)]
    ax: PathBuf,
    #[arg(long, required = true)]
    vision: Vec<PathBuf>,
    #[arg(long, default_value_t = 0.10)]
    min_gain: f64,
    #[arg(long, default_value_t = 2)]
    min_extra_successes: i64,
    #[arg(long, default_value_t = 0.05)]
    max_wrong_increase: f64,
    #[arg(long, default_value_t = 6000.0)]
    max_p95_ms: f64,
    #[arg(long)]
    out: Option<PathBuf>,
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.command {
        Commands::Verify(args) => cmd_verify(&args),
        Commands::Run(args) => cmd_run(&args),
        Commands::Report(args) => cmd_report(&args),
        Commands::Gate(args) => cmd_gate(&args),
    };
    if let Err(err) = result {
        eprintln!("latch-bench: {err}");
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------------------
// Manifest
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
struct TaskFile {
    version: u32,
    #[serde(default)]
    name: String,
    fixtures: BTreeMap<String, FixtureDef>,
    tasks: Vec<Task>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct FixtureDef {
    name: String,
    bundle_id: String,
    port: u16,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct Task {
    id: String,
    fixture: String,
    category: String,
    action: String,
    command: String,
    #[serde(default)]
    setup: Setup,
    expected: Expected,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
struct Setup {
    #[serde(default)]
    focus: Option<String>,
    #[serde(default)]
    scroll_y: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Expected {
    Activated { control: String },
    Field { field: String, equals: String },
    Focused { field: String },
    Scrolled { direction: String, min_delta: f64 },
}

fn load_tasks(path: &Path) -> Result<TaskFile, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let file: TaskFile =
        serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
    validate_tasks(&file)?;
    Ok(file)
}

fn validate_tasks(file: &TaskFile) -> Result<(), String> {
    if file.version != 1 {
        return Err(format!(
            "unsupported task manifest version {}",
            file.version
        ));
    }
    if file.tasks.len() != 20 {
        return Err(format!(
            "benchmark must contain exactly 20 tasks, found {}",
            file.tasks.len()
        ));
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut fixtures_used = std::collections::BTreeSet::new();
    for task in &file.tasks {
        if !ids.insert(task.id.clone()) {
            return Err(format!("duplicate task id {}", task.id));
        }
        if !file.fixtures.contains_key(&task.fixture) {
            return Err(format!(
                "task {} references unknown fixture {}",
                task.id, task.fixture
            ));
        }
        fixtures_used.insert(task.fixture.clone());
        let parsed = latch_core::parse_command(&task.command)
            .map_err(|e| format!("task {} command does not parse: {e}", task.id))?;
        let verb = match parsed.action {
            latch_core::Action::Click { .. } => "click",
            latch_core::Action::Type { .. } => "type",
            latch_core::Action::Scroll { .. } => "scroll",
            latch_core::Action::Focus { .. } => "focus",
        };
        if verb != task.action {
            return Err(format!(
                "task {} action field '{}' != parsed verb '{verb}'",
                task.id, task.action
            ));
        }
        if !matches!(task.category.as_str(), "ax" | "canvas") {
            return Err(format!(
                "task {} has unknown category '{}'",
                task.id, task.category
            ));
        }
        if task.category == "canvas" && task.action != "click" {
            return Err(format!(
                "task {}: canvas tasks must be click tasks",
                task.id
            ));
        }
    }
    if fixtures_used.len() != 2 {
        return Err("benchmark must exercise exactly two fixtures".into());
    }
    Ok(())
}

fn cmd_verify(args: &VerifyArgs) -> Result<(), String> {
    let file = load_tasks(&args.tasks)?;
    let mut by_category: BTreeMap<&str, usize> = BTreeMap::new();
    let mut by_action: BTreeMap<&str, usize> = BTreeMap::new();
    let mut by_fixture: BTreeMap<&str, usize> = BTreeMap::new();
    for task in &file.tasks {
        *by_category.entry(task.category.as_str()).or_default() += 1;
        *by_action.entry(task.action.as_str()).or_default() += 1;
        *by_fixture.entry(task.fixture.as_str()).or_default() += 1;
    }
    println!(
        "{}: {} tasks; by category {:?}; by action {:?}; by fixture {:?}",
        args.tasks.display(),
        file.tasks.len(),
        by_category,
        by_action,
        by_fixture
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Result schema
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
struct RunResult {
    schema: u32,
    mode: String,
    vision_model: Option<String>,
    vision_url: Option<String>,
    started_unix: u64,
    finished_unix: u64,
    host: HostInfo,
    tasks_file: String,
    app_binary: String,
    app_bundle: Option<String>,
    model_size_path: Option<String>,
    model_server_pid: Option<u32>,
    warmup: bool,
    settle_ms: u64,
    results: Vec<TaskResult>,
    summary: Summary,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct HostInfo {
    os_version: String,
    arch: String,
    machine: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct TaskResult {
    id: String,
    fixture: String,
    category: String,
    action: String,
    command: String,
    expected: Expected,
    outcome: String,
    executed: bool,
    previewed: bool,
    target_kind: Option<String>,
    time_to_preview_ms: Option<f64>,
    time_to_decision_ms: Option<f64>,
    confirm_to_done_ms: Option<f64>,
    app_reported_preview_ms: Option<f64>,
    cancel_reason: Option<String>,
    error: Option<String>,
    observed: ObservedSummary,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
struct ObservedSummary {
    last_activated: Option<String>,
    focused: Option<String>,
    fields: BTreeMap<String, String>,
    scroll_y: f64,
    scroll_events: u32,
    scroll_delta: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
struct CategoryStats {
    total: usize,
    successes: usize,
    wrong_targets: usize,
    not_attempted: usize,
    previewed: usize,
    time_to_preview_ms: Option<TimingSummary>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
struct Summary {
    tasks: usize,
    successes: usize,
    success_rate: f64,
    wrong_targets: usize,
    wrong_target_rate: f64,
    wrong_effects: usize,
    execution_failed: usize,
    not_attempted: usize,
    timeouts: usize,
    harness_errors: usize,
    previewed: usize,
    time_to_preview_ms: Option<TimingSummary>,
    time_to_decision_ms: Option<TimingSummary>,
    confirm_to_done_ms: Option<TimingSummary>,
    app_reported_preview_ms: Option<TimingSummary>,
    peak_rss_app_kb: Option<u64>,
    peak_rss_model_server_kb: Option<u64>,
    app_bundle_bytes: Option<u64>,
    model_bytes: Option<u64>,
    by_category: BTreeMap<String, CategoryStats>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
struct FixtureState {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    activated: Vec<String>,
    #[serde(default)]
    last_activated: Option<String>,
    #[serde(default)]
    fields: BTreeMap<String, String>,
    #[serde(default)]
    focused: Option<String>,
    #[serde(default)]
    scroll_y: f64,
    #[serde(default)]
    scroll_events: u32,
    #[serde(default)]
    reset_seq: u64,
}

// ---------------------------------------------------------------------------
// Tiny loopback HTTP client (fixture control only)
// ---------------------------------------------------------------------------

fn http_fixture(port: u16, method: &str, path: &str, body: Option<&str>) -> Result<String, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("fixture on 127.0.0.1:{port} is not reachable: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let payload = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("fixture request write failed: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("fixture response read failed: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let (headers, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "malformed fixture HTTP response".to_string())?;
    let status: u16 = headers
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status) {
        return Err(format!("fixture HTTP {status}: {body}"));
    }
    Ok(body.to_string())
}

fn fixture_state(port: u16) -> Result<FixtureState, String> {
    let body = http_fixture(port, "GET", "/state", None)?;
    serde_json::from_str(&body).map_err(|e| format!("invalid fixture state JSON: {e}"))
}

fn fixture_reset(port: u16, setup: &Setup) -> Result<FixtureState, String> {
    let mut req = serde_json::Map::new();
    if let Some(focus) = &setup.focus {
        req.insert("focus".into(), json!(focus));
    }
    if let Some(scroll_y) = setup.scroll_y {
        req.insert("scroll_y".into(), json!(scroll_y));
    }
    let body = Value::Object(req).to_string();
    let response = http_fixture(port, "POST", "/reset", Some(&body))?;
    serde_json::from_str(&response).map_err(|e| format!("invalid reset response JSON: {e}"))
}

fn wait_fixture_active(port: u16) -> Result<(), String> {
    for _ in 0..40 {
        if fixture_state(port)?.active {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err(format!(
        "fixture on port {port} did not become the frontmost app"
    ))
}

// ---------------------------------------------------------------------------
// Run
// ---------------------------------------------------------------------------

struct TimedEvent {
    at: Instant,
    value: Value,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn command_output(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn host_info() -> HostInfo {
    let os_version = {
        let v = command_output("sw_vers", &["-productVersion"]);
        if v.is_empty() {
            command_output("uname", &["-sr"])
        } else {
            format!("macOS {v}")
        }
    };
    HostInfo {
        os_version,
        arch: command_output("uname", &["-m"]),
        machine: command_output("sysctl", &["-n", "machdep.cpu.brand_string"]),
    }
}

fn ps_rss_kb(pid: u32) -> Option<u64> {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .ok()
}

struct RssSampler {
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    peaks: Arc<Mutex<BTreeMap<u32, u64>>>,
}

impl RssSampler {
    fn start(pids: Vec<u32>, interval: Duration) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let peaks = Arc::new(Mutex::new(BTreeMap::new()));
        let stop_thread = stop.clone();
        let peaks_thread = peaks.clone();
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                for &pid in &pids {
                    if let Some(kb) = ps_rss_kb(pid) {
                        let mut guard = peaks_thread.lock().expect("rss peaks");
                        let slot = guard.entry(pid).or_insert(0);
                        if kb > *slot {
                            *slot = kb;
                        }
                    }
                }
                thread::sleep(interval);
            }
        });
        Self {
            stop,
            handle: Some(handle),
            peaks,
        }
    }

    fn finish(mut self) -> BTreeMap<u32, u64> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.peaks.lock().expect("rss peaks").clone()
    }
}

fn dir_or_file_size(path: &Path) -> Option<u64> {
    fn walk(path: &Path, total: &mut u64) {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return;
        };
        if meta.is_dir() {
            if let Ok(entries) = fs::read_dir(path) {
                for entry in entries.flatten() {
                    walk(&entry.path(), total);
                }
            }
        } else if meta.is_file() {
            *total += meta.len();
        }
    }
    if !path.exists() {
        return None;
    }
    let mut total = 0;
    walk(path, &mut total);
    Some(total)
}

fn enclosing_app_bundle(app_binary: &Path) -> Option<PathBuf> {
    let mut cur = fs::canonicalize(app_binary).ok()?;
    while cur.pop() {
        if cur.extension().and_then(|e| e.to_str()) == Some("app") {
            return Some(cur);
        }
    }
    None
}

fn ms_since(t0: Instant, at: Instant) -> f64 {
    ((at.duration_since(t0).as_secs_f64() * 1000.0) * 100.0).round() / 100.0
}

fn wait_for_event(
    rx: &Receiver<TimedEvent>,
    id: &str,
    wanted: &[&str],
    timeout: Duration,
) -> Result<TimedEvent, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!("timed out waiting for {wanted:?} for task {id}"));
        }
        match rx.recv_timeout(remaining) {
            Ok(ev) => {
                if ev.value.get("id").and_then(|v| v.as_str()) != Some(id) {
                    continue;
                }
                if let Some(event) = ev.value.get("event").and_then(|v| v.as_str()) {
                    if wanted.contains(&event) {
                        return Ok(ev);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(format!("timed out waiting for {wanted:?} for task {id}"));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("Latch app closed its event stream".into());
            }
        }
    }
}

fn send_line(stdin: &mut ChildStdin, value: &Value) -> Result<(), String> {
    writeln!(stdin, "{value}").map_err(|e| format!("write to Latch app failed: {e}"))?;
    stdin
        .flush()
        .map_err(|e| format!("flush to Latch app failed: {e}"))
}

fn classify(
    task: &Task,
    executed_ok: Option<bool>,
    error: Option<String>,
    baseline: &FixtureState,
    observed: &FixtureState,
) -> (String, Option<String>) {
    if let Some(err) = error {
        return ("execution_failed".into(), Some(err));
    }
    if executed_ok == Some(false) {
        return (
            "execution_failed".into(),
            Some("app reported execution failure".into()),
        );
    }
    match &task.expected {
        Expected::Activated { control } => {
            if observed.last_activated.as_deref() == Some(control.as_str()) {
                ("success".into(), None)
            } else if observed.last_activated.is_some() {
                (
                    "wrong_target".into(),
                    Some(format!(
                        "activated {:?} instead of {control}",
                        observed.last_activated
                    )),
                )
            } else {
                (
                    "wrong_effect".into(),
                    Some("no control was activated".into()),
                )
            }
        }
        Expected::Focused { field } => {
            if observed.focused.as_deref() == Some(field.as_str()) {
                ("success".into(), None)
            } else if observed.focused.is_some() {
                (
                    "wrong_target".into(),
                    Some(format!("focused {:?} instead of {field}", observed.focused)),
                )
            } else {
                (
                    "wrong_effect".into(),
                    Some("no text field gained focus".into()),
                )
            }
        }
        Expected::Field { field, equals } => {
            let got = observed.fields.get(field).cloned().unwrap_or_default();
            if &got == equals {
                ("success".into(), None)
            } else {
                let another_changed = observed.fields.iter().any(|(other, value)| {
                    other != field && baseline.fields.get(other) != Some(value)
                });
                let expected_unchanged = baseline.fields.get(field) == observed.fields.get(field);
                if another_changed && expected_unchanged {
                    (
                        "wrong_target".into(),
                        Some(format!(
                            "text landed in a different field; {field} is still {got:?}"
                        )),
                    )
                } else {
                    (
                        "wrong_effect".into(),
                        Some(format!("{field} is {got:?}, expected {equals:?}")),
                    )
                }
            }
        }
        Expected::Scrolled {
            direction,
            min_delta,
        } => {
            let delta = observed.scroll_y - baseline.scroll_y;
            let ok = match direction.as_str() {
                "down" => delta >= *min_delta,
                "up" => delta <= -*min_delta,
                _ => false,
            };
            if ok {
                ("success".into(), None)
            } else {
                (
                    "wrong_effect".into(),
                    Some(format!(
                        "scroll delta {delta:.1} pt does not satisfy {direction} ≥ {min_delta} pt"
                    )),
                )
            }
        }
    }
}

fn run_one_task(
    task: &Task,
    file: &TaskFile,
    stdin: &mut ChildStdin,
    rx: &Receiver<TimedEvent>,
    settle_ms: u64,
    timeout_ms: u64,
) -> TaskResult {
    let fixture = &file.fixtures[&task.fixture];
    let mut out = TaskResult {
        id: task.id.clone(),
        fixture: task.fixture.clone(),
        category: task.category.clone(),
        action: task.action.clone(),
        command: task.command.clone(),
        expected: task.expected.clone(),
        outcome: "harness_error".into(),
        executed: false,
        previewed: false,
        target_kind: None,
        time_to_preview_ms: None,
        time_to_decision_ms: None,
        confirm_to_done_ms: None,
        app_reported_preview_ms: None,
        cancel_reason: None,
        error: None,
        observed: ObservedSummary::default(),
    };

    if let Err(err) = fixture_reset(fixture.port, &task.setup) {
        out.error = Some(format!("fixture reset failed: {err}"));
        return out;
    }
    if let Err(err) = wait_fixture_active(fixture.port) {
        out.error = Some(format!("fixture activation failed: {err}"));
        return out;
    }
    let baseline = match fixture_state(fixture.port) {
        Ok(s) => s,
        Err(err) => {
            out.error = Some(err);
            return out;
        }
    };
    thread::sleep(Duration::from_millis(settle_ms));
    let mut observed = baseline.clone();

    let timeout = Duration::from_millis(timeout_ms);
    let t0 = Instant::now();
    if let Err(err) = send_line(
        stdin,
        &json!({"op": "command", "id": task.id, "text": task.command}),
    ) {
        out.error = Some(err);
        return out;
    }
    let first = match wait_for_event(rx, &task.id, &["preview", "cancelled"], timeout) {
        Ok(ev) => ev,
        Err(err) => {
            let _ = send_line(stdin, &json!({"op": "stop", "id": task.id}));
            out.outcome = "timeout".into();
            out.error = Some(err);
            out.time_to_decision_ms = Some(ms_since(t0, Instant::now()));
            return out;
        }
    };
    let first_event = first
        .value
        .get("event")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if first_event == "cancelled" {
        out.time_to_decision_ms = Some(ms_since(t0, first.at));
        out.cancel_reason = first
            .value
            .get("reason")
            .and_then(|v| v.as_str())
            .map(String::from);
        out.outcome = "not_attempted".into();
        thread::sleep(Duration::from_millis(60));
        observed = fixture_state(fixture.port).unwrap_or_else(|_| baseline.clone());
    } else {
        out.previewed = true;
        out.time_to_preview_ms = Some(ms_since(t0, first.at));
        out.app_reported_preview_ms = first.value.get("elapsed_ms").and_then(|v| v.as_f64());
        out.target_kind = first
            .value
            .get("target_kind")
            .and_then(|v| v.as_str())
            .map(String::from);

        let t_confirm = Instant::now();
        if let Err(err) = send_line(stdin, &json!({"op": "confirm", "id": task.id})) {
            out.error = Some(err);
            out.outcome = "harness_error".into();
            return out;
        }
        match wait_for_event(rx, &task.id, &["done", "cancelled"], timeout) {
            Ok(second) => {
                let second_event = second
                    .value
                    .get("event")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                out.time_to_decision_ms = Some(ms_since(t0, second.at));
                out.confirm_to_done_ms = Some(ms_since(t_confirm, second.at));
                if second_event == "cancelled" {
                    out.cancel_reason = second
                        .value
                        .get("reason")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    out.outcome = "not_attempted".into();
                } else {
                    out.executed = true;
                    let ok = second.value.get("ok").and_then(|v| v.as_bool());
                    let err = if ok == Some(false) {
                        second
                            .value
                            .get("error")
                            .and_then(|v| v.as_str())
                            .map(String::from)
                    } else {
                        None
                    };
                    thread::sleep(Duration::from_millis(90));
                    observed = fixture_state(fixture.port).unwrap_or_else(|_| baseline.clone());
                    let (outcome, detail) = classify(task, ok, err, &baseline, &observed);
                    out.outcome = outcome;
                    if let Some(detail) = detail {
                        out.cancel_reason.get_or_insert(detail.clone());
                        if out.outcome == "execution_failed" {
                            out.error = Some(detail);
                        }
                    }
                }
                if out.outcome == "not_attempted" {
                    thread::sleep(Duration::from_millis(60));
                    observed = fixture_state(fixture.port).unwrap_or_else(|_| baseline.clone());
                }
            }
            Err(err) => {
                let _ = send_line(stdin, &json!({"op": "stop", "id": task.id}));
                out.outcome = "timeout".into();
                out.error = Some(err);
                out.time_to_decision_ms = Some(ms_since(t0, Instant::now()));
                return out;
            }
        }
    }

    out.observed = ObservedSummary {
        last_activated: observed.last_activated.clone(),
        focused: observed.focused.clone(),
        fields: observed.fields.clone(),
        scroll_y: observed.scroll_y,
        scroll_events: observed.scroll_events,
        scroll_delta: Some(((observed.scroll_y - baseline.scroll_y) * 100.0).round() / 100.0),
    };
    out
}

fn summarize(
    results: &[TaskResult],
    peaks: &BTreeMap<u32, u64>,
    server_pid: Option<u32>,
    app_bundle_bytes: Option<u64>,
    model_bytes: Option<u64>,
) -> Summary {
    let tasks = results.len();
    let successes = results.iter().filter(|r| r.outcome == "success").count();
    let wrong_targets = results
        .iter()
        .filter(|r| r.outcome == "wrong_target")
        .count();
    let wrong_effects = results
        .iter()
        .filter(|r| r.outcome == "wrong_effect")
        .count();
    let execution_failed = results
        .iter()
        .filter(|r| r.outcome == "execution_failed")
        .count();
    let not_attempted = results
        .iter()
        .filter(|r| r.outcome == "not_attempted")
        .count();
    let timeouts = results.iter().filter(|r| r.outcome == "timeout").count();
    let harness_errors = results
        .iter()
        .filter(|r| r.outcome == "harness_error")
        .count();
    let preview_times: Vec<f64> = results
        .iter()
        .filter_map(|r| r.time_to_preview_ms)
        .collect();
    let decision_times: Vec<f64> = results
        .iter()
        .filter_map(|r| r.time_to_decision_ms)
        .collect();
    let confirm_times: Vec<f64> = results
        .iter()
        .filter_map(|r| r.confirm_to_done_ms)
        .collect();
    let app_preview_times: Vec<f64> = results
        .iter()
        .filter_map(|r| r.app_reported_preview_ms)
        .collect();

    let mut by_category: BTreeMap<String, CategoryStats> = BTreeMap::new();
    for task in results {
        let entry = by_category.entry(task.category.clone()).or_default();
        entry.total += 1;
        if task.outcome == "success" {
            entry.successes += 1;
        }
        if task.outcome == "wrong_target" {
            entry.wrong_targets += 1;
        }
        if task.outcome == "not_attempted" {
            entry.not_attempted += 1;
        }
        if task.previewed {
            entry.previewed += 1;
        }
    }
    for (category, entry) in by_category.iter_mut() {
        let times: Vec<f64> = results
            .iter()
            .filter(|r| &r.category == category)
            .filter_map(|r| r.time_to_preview_ms)
            .collect();
        entry.time_to_preview_ms = summarize_ms(&times);
    }

    Summary {
        tasks,
        successes,
        success_rate: ratio(successes, tasks),
        wrong_targets,
        wrong_target_rate: ratio(wrong_targets, tasks),
        wrong_effects,
        execution_failed,
        not_attempted,
        timeouts,
        harness_errors,
        previewed: preview_times.len(),
        time_to_preview_ms: summarize_ms(&preview_times),
        time_to_decision_ms: summarize_ms(&decision_times),
        confirm_to_done_ms: summarize_ms(&confirm_times),
        app_reported_preview_ms: summarize_ms(&app_preview_times),
        peak_rss_app_kb: None,
        peak_rss_model_server_kb: server_pid.and_then(|pid| peaks.get(&pid).copied()),
        app_bundle_bytes,
        model_bytes,
        by_category,
    }
}

fn cmd_run(args: &RunArgs) -> Result<(), String> {
    let file = load_tasks(&args.tasks)?;
    let mode = match args.mode.as_str() {
        "ax" => VisionMode::Off,
        "ax+vision" => VisionMode::Fallback,
        other => return Err(format!("unknown mode {other}")),
    };
    let vision_model = match &args.model {
        Some(id) => {
            Some(VisionModel::from_id(id).ok_or_else(|| format!("unknown vision model {id}"))?)
        }
        None if mode == VisionMode::Fallback => {
            return Err(
                "--mode ax+vision requires --model (ui-tars-2b-sft or qwen3-vl-2b-instruct)".into(),
            )
        }
        None => None,
    };
    if mode == VisionMode::Fallback && args.vision_url.is_none() {
        return Err("--mode ax+vision requires --vision-url http://127.0.0.1:<port>".into());
    }
    if !args.app.is_file() {
        return Err(format!(
            "Latch app binary not found at {}",
            args.app.display()
        ));
    }
    let vision_url = match &args.vision_url {
        Some(url) => Some(latch_core::local_http::validate_base_url(url)?),
        None => None,
    };

    // Confirm both fixtures are running before spawning the app.
    for (key, def) in &file.fixtures {
        fixture_state(def.port)
            .map_err(|e| format!("fixture '{key}' ({}) not ready: {e}", def.name))?;
    }

    // Temporary config: exactly the two fixture apps are allowlisted.
    let temp_dir = std::env::temp_dir().join(format!("latch-bench-{}", std::process::id()));
    let config_path = temp_dir.join("config.json");
    let mut config = Config::default();
    config.allowlist = file
        .fixtures
        .values()
        .map(|f| AllowedApp::new(f.bundle_id.clone(), f.name.clone()))
        .collect();
    config.vision.mode = mode;
    if let Some(model) = vision_model {
        config.vision.model = model;
    }
    if let Some(url) = &vision_url {
        config.vision.server_url = url.clone();
    }
    config
        .save(&config_path)
        .map_err(|e| format!("write benchmark config: {e}"))?;

    let mut app_cmd = Command::new(&args.app);
    app_cmd
        .arg("--config")
        .arg(&config_path)
        .arg("--automation")
        .arg("--mode")
        .arg(&args.mode);
    if let Some(url) = &vision_url {
        app_cmd.arg("--vision-url").arg(url);
    }
    if let Some(model) = &args.model {
        app_cmd.arg("--vision-model").arg(model);
    }
    app_cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child: Child = app_cmd
        .spawn()
        .map_err(|e| format!("could not start Latch app {}: {e}", args.app.display()))?;
    let app_pid = child.id();
    let mut stdin = child.stdin.take().ok_or("no stdin pipe for Latch app")?;
    let stdout = child.stdout.take().ok_or("no stdout pipe for Latch app")?;

    let (event_tx, event_rx) = mpsc::channel::<TimedEvent>();
    let reader = thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            let Ok(line) = line else { break };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let at = Instant::now();
            match serde_json::from_str::<Value>(trimmed) {
                Ok(value) => {
                    if event_tx.send(TimedEvent { at, value }).is_err() {
                        break;
                    }
                }
                Err(_) => eprintln!("latch-bench: non-JSON stdout from app: {trimmed}"),
            }
        }
    });

    let mut sample_pids = vec![app_pid];
    if let Some(pid) = args.model_server_pid {
        sample_pids.push(pid);
    }
    let sampler = RssSampler::start(sample_pids, Duration::from_millis(20));

    // Wait for the app's `ready` event (it has no task id).
    let ready_deadline = Instant::now() + Duration::from_secs(15);
    let mut ready = false;
    loop {
        let remaining = ready_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match event_rx.recv_timeout(remaining) {
            Ok(ev) => {
                if ev.value.get("event").and_then(|v| v.as_str()) == Some("ready") {
                    ready = true;
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if !ready {
        let _ = child.kill();
        let _ = child.wait();
        let _ = sampler.finish();
        let _ = reader.join();
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(
            "Latch app did not emit ready (is Accessibility granted? is the app path correct?)"
                .into(),
        );
    }

    let started_unix = now_unix();
    let mut results = Vec::new();
    if args.warmup {
        let warm_task = if mode == VisionMode::Fallback {
            file.tasks
                .iter()
                .find(|t| t.category == "canvas")
                .or_else(|| file.tasks.first())
        } else {
            file.tasks.first()
        };
        if let Some(task) = warm_task {
            eprintln!("latch-bench: warm-up with {} (not counted)", task.id);
            let warm = run_one_task(
                task,
                &file,
                &mut stdin,
                &event_rx,
                args.settle_ms,
                args.timeout_ms,
            );
            eprintln!("latch-bench: warm-up outcome {}", warm.outcome);
            thread::sleep(Duration::from_millis(100));
        }
    }

    for (index, task) in file.tasks.iter().enumerate() {
        let result = run_one_task(
            task,
            &file,
            &mut stdin,
            &event_rx,
            args.settle_ms,
            args.timeout_ms,
        );
        eprintln!(
            "latch-bench: [{:>2}/{}] {} {:<6} preview={:?} ms -> {}",
            index + 1,
            file.tasks.len(),
            task.id,
            result.action,
            result.time_to_preview_ms.map(|v| format!("{v:.0}")),
            result.outcome
        );
        results.push(result);
    }

    // Shut the app down cleanly, then collect sampler peaks.
    let _ = send_line(&mut stdin, &json!({"op": "quit"}));
    thread::sleep(Duration::from_millis(120));
    let _ = child.kill();
    let _ = child.wait();
    let peaks = sampler.finish();
    let _ = reader.join();
    let _ = fs::remove_dir_all(&temp_dir);

    let app_bundle = args
        .app_bundle
        .clone()
        .or_else(|| enclosing_app_bundle(&args.app));
    let app_bundle_bytes = app_bundle.as_deref().and_then(dir_or_file_size);
    let model_bytes = args.model_size_path.as_deref().and_then(dir_or_file_size);
    let mut summary = summarize(
        &results,
        &peaks,
        args.model_server_pid,
        app_bundle_bytes,
        model_bytes,
    );
    summary.peak_rss_app_kb = peaks.get(&app_pid).copied();

    let run = RunResult {
        schema: 1,
        mode: args.mode.clone(),
        vision_model: args.model.clone(),
        vision_url: vision_url.clone(),
        started_unix,
        finished_unix: now_unix(),
        host: host_info(),
        tasks_file: args.tasks.display().to_string(),
        app_binary: args.app.display().to_string(),
        app_bundle: app_bundle.map(|p| p.display().to_string()),
        model_size_path: args
            .model_size_path
            .as_ref()
            .map(|p| p.display().to_string()),
        model_server_pid: args.model_server_pid,
        warmup: args.warmup,
        settle_ms: args.settle_ms,
        results,
        summary,
    };
    if let Some(parent) = args.out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    fs::write(
        &args.out,
        serde_json::to_string_pretty(&run).expect("result serializes") + "\n",
    )
    .map_err(|e| format!("write {}: {e}", args.out.display()))?;
    eprintln!(
        "latch-bench: wrote {} ({}/{} success, {} wrong-target, median preview {} ms)",
        args.out.display(),
        run.summary.successes,
        run.summary.tasks,
        run.summary.wrong_targets,
        run.summary
            .time_to_preview_ms
            .as_ref()
            .map(|t| format!("{:.0}", t.median_ms))
            .unwrap_or_else(|| "n/a".into())
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

fn load_result(path: &Path) -> Result<RunResult, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))
}

fn run_label(run: &RunResult) -> String {
    match (&run.vision_model, run.mode.as_str()) {
        (Some(model), _) => format!("AX + vision ({model})"),
        (None, "ax") => "Accessibility only".to_string(),
        _ => run.mode.clone(),
    }
}

fn fmt_ms(opt: Option<&TimingSummary>) -> String {
    match opt {
        Some(t) => format!("{:.0} / {:.0} ms (n={})", t.median_ms, t.p95_ms, t.n),
        None => "n/a".to_string(),
    }
}

fn fmt_rss(kb: Option<u64>) -> String {
    kb.map(|v| format!("{:.1} MiB", v as f64 / 1024.0))
        .unwrap_or_else(|| "n/a".into())
}

fn fmt_bytes_opt(bytes: Option<u64>) -> String {
    bytes.map(format_bytes).unwrap_or_else(|| "n/a".into())
}

fn outcome_cell(result: &TaskResult) -> String {
    let icon = match result.outcome.as_str() {
        "success" => "PASS",
        "wrong_target" => "WRONG TARGET",
        "wrong_effect" => "wrong effect",
        "execution_failed" => "exec failed",
        "not_attempted" => "not attempted",
        "timeout" => "timeout",
        _ => "harness error",
    };
    match result.time_to_preview_ms {
        Some(ms) => format!("{icon} ({ms:.0} ms)"),
        None => icon.to_string(),
    }
}

fn cmd_report(args: &ReportArgs) -> Result<(), String> {
    let runs: Vec<RunResult> = args
        .results
        .iter()
        .map(|p| load_result(p))
        .collect::<Result<_, _>>()?;
    let mut md = String::new();
    md.push_str("# Latch benchmark report\n\n");
    md.push_str("Generated by `latch-bench report` from the result JSON files listed below. ");
    md.push_str("Time to preview is measured from writing the command to receiving the app's `preview` (or terminal `cancelled`) event. ");
    md.push_str("Median is the conventional median; p95 uses nearest-rank. Wrong-target rate counts executed actions that landed on the wrong control, over all 20 tasks.\n\n");

    md.push_str("## Summary\n\n");
    md.push_str("| Run | Success | Success rate | Wrong target | Wrong-target rate | Not attempted | Time to preview median / p95 | Time to decision median / p95 | Peak RSS app | Peak RSS model server | App bundle | Model files |\n");
    md.push_str("|---|---:|---:|---:|---:|---:|---|---|---|---:|---:|---:|\n");
    for run in &runs {
        let s = &run.summary;
        md.push_str(&format!(
            "| {} | {}/{} | {:.1}% | {} | {:.1}% | {} | {} | {} | {} | {} | {} | {} |\n",
            run_label(run),
            s.successes,
            s.tasks,
            s.success_rate * 100.0,
            s.wrong_targets,
            s.wrong_target_rate * 100.0,
            s.not_attempted,
            fmt_ms(s.time_to_preview_ms.as_ref()),
            fmt_ms(s.time_to_decision_ms.as_ref()),
            fmt_rss(s.peak_rss_app_kb),
            fmt_rss(s.peak_rss_model_server_kb),
            fmt_bytes_opt(s.app_bundle_bytes),
            fmt_bytes_opt(s.model_bytes),
        ));
    }

    md.push_str("\n### Breakdown by task category\n\n");
    for run in &runs {
        md.push_str(&format!("**{}**\n\n", run_label(run)));
        md.push_str("| Category | Success | Wrong target | Not attempted | Previewed | Time to preview median / p95 |\n|---|---:|---:|---:|---:|---|\n");
        for (category, c) in &run.summary.by_category {
            md.push_str(&format!(
                "| {} | {}/{} | {} | {} | {} | {} |\n",
                category,
                c.successes,
                c.total,
                c.wrong_targets,
                c.not_attempted,
                c.previewed,
                fmt_ms(c.time_to_preview_ms.as_ref())
            ));
        }
        md.push('\n');
    }

    md.push_str("## Per-task outcomes\n\n");
    md.push_str("Cell = outcome (time to preview). `—` means the app cancelled before preview, so no preview latency exists.\n\n");
    md.push_str("| Task | Command |");
    for run in &runs {
        md.push_str(&format!(" {} |", run_label(run)));
    }
    md.push('\n');
    md.push_str("|---|---|");
    for _ in &runs {
        md.push_str("---|");
    }
    md.push('\n');
    if let Some(first) = runs.first() {
        for (idx, task) in first.results.iter().enumerate() {
            md.push_str(&format!(
                "| {} | `{}` |",
                task.id,
                task.command.replace('|', "\\|")
            ));
            for run in &runs {
                let cell = run
                    .results
                    .get(idx)
                    .map(outcome_cell)
                    .unwrap_or_else(|| "—".into());
                md.push_str(&format!(" {cell} |"));
            }
            md.push('\n');
        }
    }

    md.push_str("\n## Environment\n\n");
    for run in &runs {
        md.push_str(&format!(
            "- **{}**: {} · {} · {} · app `{}` · model `{}` · warm-up `{}` · settle `{} ms`\n",
            run_label(run),
            run.host.os_version,
            run.host.machine,
            run.host.arch,
            run.app_binary,
            run.vision_model
                .as_deref()
                .unwrap_or("none (typed commands only)"),
            run.warmup,
            run.settle_ms,
        ));
    }
    md.push_str("\nApp and model sizes are reported separately. Peak RSS for the optional vision service is reported separately from the app's own peak RSS (the service is a separate local process, `llama-server`). The Apple Silicon model's unified memory is shared between both processes, so do not add them as if they were disjoint.\n");

    match &args.out {
        Some(out) => {
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("create {}: {e}", parent.display()))?;
            }
            fs::write(out, &md).map_err(|e| format!("write {}: {e}", out.display()))?;
            println!("wrote {}", out.display());
        }
        None => print!("{md}"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Vision ship gate
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
struct GateCandidate {
    run: String,
    result_path: String,
    success_rate: f64,
    extra_successes: i64,
    gain: f64,
    wrong_target_rate: f64,
    wrong_target_increase: f64,
    p95_time_to_preview_ms: Option<f64>,
    peak_rss_model_server_kb: Option<u64>,
    model_bytes: Option<u64>,
    canvas_successes: usize,
    canvas_total: usize,
    checks: GateChecks,
    passes: bool,
}

#[derive(Debug, Clone, Serialize)]
struct GateChecks {
    gain_at_least_min: bool,
    extra_successes_at_least_min: bool,
    wrong_target_increase_within_limit: bool,
    p95_within_limit: bool,
}

#[derive(Debug, Clone, Serialize)]
struct GateDecision {
    ship_vision: bool,
    selected: Option<String>,
    reason: String,
}

#[derive(Debug, Clone, Serialize)]
struct GateReport {
    ax: GateCandidate,
    criteria: Value,
    candidates: Vec<GateCandidate>,
    decision: GateDecision,
}

fn gate_candidate(
    ax: &RunResult,
    run: &RunResult,
    path: &Path,
    min_gain: f64,
    min_extra_successes: i64,
    max_wrong_increase: f64,
    max_p95_ms: f64,
) -> GateCandidate {
    let gain = run.summary.success_rate - ax.summary.success_rate;
    let extra_successes = run.summary.successes as i64 - ax.summary.successes as i64;
    let wrong_target_increase = run.summary.wrong_target_rate - ax.summary.wrong_target_rate;
    let p95 = run.summary.time_to_preview_ms.as_ref().map(|t| t.p95_ms);
    let checks = GateChecks {
        gain_at_least_min: gain + 1e-9 >= min_gain,
        extra_successes_at_least_min: extra_successes >= min_extra_successes,
        wrong_target_increase_within_limit: wrong_target_increase <= max_wrong_increase + 1e-9,
        p95_within_limit: p95.map(|v| v <= max_p95_ms).unwrap_or(false),
    };
    let passes = checks.gain_at_least_min
        && checks.extra_successes_at_least_min
        && checks.wrong_target_increase_within_limit
        && checks.p95_within_limit;
    let canvas = run.summary.by_category.get("canvas");
    GateCandidate {
        run: run_label(run),
        result_path: path.display().to_string(),
        success_rate: run.summary.success_rate,
        extra_successes,
        gain,
        wrong_target_rate: run.summary.wrong_target_rate,
        wrong_target_increase,
        p95_time_to_preview_ms: p95,
        peak_rss_model_server_kb: run.summary.peak_rss_model_server_kb,
        model_bytes: run.summary.model_bytes,
        canvas_successes: canvas.map(|c| c.successes).unwrap_or(0),
        canvas_total: canvas.map(|c| c.total).unwrap_or(0),
        checks,
        passes,
    }
}

fn cmd_gate(args: &GateArgs) -> Result<(), String> {
    let ax = load_result(&args.ax)?;
    if ax.mode != "ax" {
        return Err("--ax must point to a run with --mode ax".into());
    }
    if ax.summary.tasks != 20 {
        return Err("AX result does not contain 20 tasks".into());
    }
    let mut candidates = Vec::new();
    for path in &args.vision {
        let run = load_result(path)?;
        if run.mode != "ax+vision" {
            return Err(format!("{} is not an ax+vision run", path.display()));
        }
        if run.results.len() != ax.results.len() {
            return Err(format!(
                "{} has a different number of tasks",
                path.display()
            ));
        }
        candidates.push(gate_candidate(
            &ax,
            &run,
            path,
            args.min_gain,
            args.min_extra_successes,
            args.max_wrong_increase,
            args.max_p95_ms,
        ));
    }
    let ax_candidate = gate_candidate(&ax, &ax, &args.ax, 0.0, 0, 0.0, f64::INFINITY);

    let mut passing: Vec<&GateCandidate> = candidates.iter().filter(|c| c.passes).collect();
    passing.sort_by(|a, b| {
        b.success_rate
            .total_cmp(&a.success_rate)
            .then_with(|| a.wrong_target_rate.total_cmp(&b.wrong_target_rate))
            .then_with(|| {
                a.p95_time_to_preview_ms
                    .unwrap_or(f64::INFINITY)
                    .total_cmp(&b.p95_time_to_preview_ms.unwrap_or(f64::INFINITY))
            })
            .then_with(|| {
                a.peak_rss_model_server_kb
                    .unwrap_or(u64::MAX)
                    .cmp(&b.peak_rss_model_server_kb.unwrap_or(u64::MAX))
            })
            .then_with(|| {
                a.model_bytes
                    .unwrap_or(u64::MAX)
                    .cmp(&b.model_bytes.unwrap_or(u64::MAX))
            })
    });
    let decision = if let Some(best) = passing.first() {
        GateDecision {
            ship_vision: true,
            selected: Some(best.run.clone()),
            reason: format!(
                "{} passes every pre-registered criterion: +{:.1} percentage points success ({} extra tasks), wrong-target change {:+.1} points, p95 time to preview {:.0} ms.",
                best.run,
                best.gain * 100.0,
                best.extra_successes,
                best.wrong_target_increase * 100.0,
                best.p95_time_to_preview_ms.unwrap_or(f64::NAN)
            ),
        }
    } else {
        GateDecision {
            ship_vision: false,
            selected: None,
            reason: "No vision candidate met all pre-registered criteria (gain, extra successes, wrong-target limit, p95 limit). Keep vision off; ship the typed-only Accessibility build.".into(),
        }
    };
    let report = GateReport {
        ax: ax_candidate,
        criteria: json!({
            "min_gain_absolute": args.min_gain,
            "min_extra_successes": args.min_extra_successes,
            "max_wrong_target_rate_increase": args.max_wrong_increase,
            "max_p95_time_to_preview_ms": args.max_p95_ms,
            "selection": "highest success rate, then lowest wrong-target rate, then lowest p95 preview latency, then lowest model-server RSS, then smallest model files",
        }),
        candidates,
        decision,
    };
    let text = serde_json::to_string_pretty(&report).expect("gate serializes");
    match &args.out {
        Some(out) => {
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("create {}: {e}", parent.display()))?;
            }
            fs::write(out, text + "\n").map_err(|e| format!("write {}: {e}", out.display()))?;
        }
        None => println!("{text}"),
    }
    let d = &report.decision;
    eprintln!(
        "gate: ship_vision={} selected={:?} — {}",
        d.ship_vision, d.selected, d.reason
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_manifest_validates() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks/tasks.json");
        let file = load_tasks(&path).unwrap();
        assert_eq!(file.tasks.len(), 20);
        let canvas = file.tasks.iter().filter(|t| t.category == "canvas").count();
        assert_eq!(canvas, 5);
    }

    #[test]
    fn classification_distinguishes_wrong_target_from_wrong_effect() {
        let task = Task {
            id: "T".into(),
            fixture: "desk".into(),
            category: "ax".into(),
            action: "click".into(),
            command: "click Archive".into(),
            setup: Setup::default(),
            expected: Expected::Activated {
                control: "archive".into(),
            },
        };
        let baseline = FixtureState::default();
        let mut observed = FixtureState::default();
        observed.last_activated = Some("archive".into());
        assert_eq!(
            classify(&task, Some(true), None, &baseline, &observed).0,
            "success"
        );
        observed.last_activated = Some("share_link".into());
        assert_eq!(
            classify(&task, Some(true), None, &baseline, &observed).0,
            "wrong_target"
        );
        observed.last_activated = None;
        assert_eq!(
            classify(&task, Some(true), None, &baseline, &observed).0,
            "wrong_effect"
        );
    }

    #[test]
    fn scroll_classification_uses_baseline_delta() {
        let task = Task {
            id: "S".into(),
            fixture: "desk".into(),
            category: "ax".into(),
            action: "scroll".into(),
            command: "scroll up 3".into(),
            setup: Setup {
                focus: None,
                scroll_y: Some(320.0),
            },
            expected: Expected::Scrolled {
                direction: "up".into(),
                min_delta: 12.0,
            },
        };
        let baseline = FixtureState {
            scroll_y: 320.0,
            ..Default::default()
        };
        let mut observed = FixtureState {
            scroll_y: 260.0,
            ..Default::default()
        };
        assert_eq!(
            classify(&task, Some(true), None, &baseline, &observed).0,
            "success"
        );
        observed.scroll_y = 360.0;
        assert_eq!(
            classify(&task, Some(true), None, &baseline, &observed).0,
            "wrong_effect"
        );
    }
}
