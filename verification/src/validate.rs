use clap::{Args, Parser, Subcommand};
use log::error;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::env;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};
use std::time::{SystemTime, UNIX_EPOCH};

const DEFAULT_SPECS_DIR: &str = "verification/tla_specs";
const DEFAULT_TLA2TOOLS_JAR: &str = "/Applications/TLA+ Toolbox.app/Contents/Eclipse/tla2tools.jar";
const DEFAULT_TLC_WORKERS: usize = 8;
const DEFAULT_FAILURE_CONTEXT: usize = 3;

#[derive(Debug, Clone)]
pub struct ValidationOptions {
    pub logs: PathBuf,
    pub specs: PathBuf,
    pub tla2tools: PathBuf,
    pub tlc_workers: usize,
    pub only: Option<String>,
    pub json: bool,
    pub workspace_root: Option<PathBuf>,
}

#[derive(Parser, Debug)]
#[command(name = "tla-validate")]
#[command(about = "Validate recorded engine traces against TLA+ trace specs")]
struct Cli {
    #[command(subcommand)]
    command: Option<CommandKind>,

    #[command(flatten)]
    options: ValidateArgs,
}

#[derive(Subcommand, Debug)]
enum CommandKind {
    Diagnose(DiagnoseArgs),
}

#[derive(Args, Debug, Clone)]
struct ValidateArgs {
    #[arg(long, alias = "traces", value_name = "DIR")]
    logs: PathBuf,

    #[arg(long, default_value = DEFAULT_SPECS_DIR, value_name = "DIR")]
    specs: PathBuf,

    #[arg(long, value_name = "SPEC_A,SPEC_B")]
    only: Option<String>,

    #[arg(long, default_value = DEFAULT_TLA2TOOLS_JAR, value_name = "JAR")]
    tla2tools: PathBuf,

    #[arg(long, default_value_t = DEFAULT_TLC_WORKERS, value_name = "COUNT")]
    tlc_workers: usize,

    #[arg(long)]
    json: bool,
}

#[derive(Args, Debug)]
struct DiagnoseArgs {
    spec: String,

    #[arg(long, alias = "traces", value_name = "DIR")]
    logs: PathBuf,

    #[arg(long, default_value = DEFAULT_SPECS_DIR, value_name = "DIR")]
    specs: PathBuf,

    #[arg(long, default_value = DEFAULT_TLA2TOOLS_JAR, value_name = "JAR")]
    tla2tools: PathBuf,

    #[arg(long, default_value_t = DEFAULT_TLC_WORKERS, value_name = "COUNT")]
    tlc_workers: usize,

    #[arg(long, default_value_t = DEFAULT_FAILURE_CONTEXT)]
    context: usize,
}

#[derive(Debug, Clone)]
struct SpecLayout {
    name: String,
    source_dir: PathBuf,
    base_spec: PathBuf,
    trace_spec: PathBuf,
    config: Option<PathBuf>,
}

#[derive(Debug)]
struct TlcRun {
    success: bool,
    diameter: Option<usize>,
    raw_output: String,
}

#[derive(Debug, Clone)]
struct TraceWindow {
    failing_entry: Option<Value>,
    context: Vec<Value>,
}

#[derive(Debug, Clone)]
struct TraceEvent {
    event: String,
    event_args: Vec<String>,
}

const TRACE_METADATA_FIELDS: &[&str] = &[
    "clock",
    "spec",
    "producer",
    "event",
    "event_args",
    "source_file",
    "source_line",
];

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum SpecStatus {
    Skip,
    None,
    Ok,
    Fail,
}

#[derive(Debug, Serialize)]
struct ValidationReport {
    results: Vec<SpecReport>,
}

#[derive(Debug, Serialize, Clone)]
struct SpecReport {
    spec: String,
    status: SpecStatus,
    message: Option<String>,
    trace_length: Option<usize>,
    tlc_diameter: Option<usize>,
    trace_file: Option<String>,
    trace_spec_file: Option<String>,
    failing_entry: Option<Value>,
    context: Vec<Value>,
    tlc_raw_output: Option<String>,
}

#[derive(Debug, Serialize)]
struct DiagnoseReport {
    spec: String,
    status: SpecStatus,
    trace_length: Option<usize>,
    tlc_diameter: Option<usize>,
    failing_entry: Option<Value>,
    context: Vec<Value>,
    source_file: Option<String>,
    source_line: Option<u64>,
    trace_event: Option<String>,
    naming_mismatch: Option<bool>,
    trace_spec_excerpt: Option<SpecExcerpt>,
    base_spec_excerpt: Option<SpecExcerpt>,
    tlc_raw_output: Option<String>,
    message: Option<String>,
    /// Human-readable explanation of what the trace model was trying
    /// to do with the failing entry and why it failed.
    event_context: Option<String>,
}

#[derive(Debug, Serialize)]
struct SpecExcerpt {
    file: String,
    line: usize,
    snippet: String,
}

pub fn run_validation_from_iter<I, T>(args: I) -> Result<ExitCode, String>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = Cli::parse_from(args);
    run(cli)
}

pub fn validate_and_print(options: &ValidationOptions) -> Result<bool, String> {
    let reports = validate_specs(options, DEFAULT_FAILURE_CONTEXT)?;
    if options.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&ValidationReport {
                results: reports.clone(),
            })
            .map_err(|error| format!("failed to encode validation report: {error}"))?
        );
    } else {
        print_human_report(&reports);
    }
    Ok(!reports
        .iter()
        .any(|report| report.status == SpecStatus::Fail))
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        Some(CommandKind::Diagnose(args)) => run_diagnose(args),
        None => run_validate(cli.options),
    }
}

fn run_validate(options: ValidateArgs) -> Result<ExitCode, String> {
    let valid = validate_and_print(&ValidationOptions {
        logs: options.logs,
        specs: options.specs,
        tla2tools: options.tla2tools,
        tlc_workers: options.tlc_workers,
        only: options.only,
        json: options.json,
        workspace_root: None,
    })?;
    Ok(ExitCode::from(if valid { 0 } else { 1 }))
}

fn run_diagnose(args: DiagnoseArgs) -> Result<ExitCode, String> {
    let specs = discover_specs(&args.specs)?;
    let spec = specs
        .into_iter()
        .find(|candidate| candidate.name == args.spec)
        .ok_or_else(|| format!("unknown spec {}", args.spec))?;
    let tla2tools = resolve_process_path(&args.tla2tools)?;
    let report = with_validation_workspace(None, |workspace_root| {
        validate_spec(
            &spec,
            &args.logs,
            &tla2tools,
            args.tlc_workers,
            args.context,
            workspace_root,
        )
    })?;
    let diagnosis = build_diagnose_report(&spec, report)?;
    let failed = diagnosis.status == SpecStatus::Fail;
    println!(
        "{}",
        serde_json::to_string_pretty(&diagnosis)
            .map_err(|error| format!("failed to encode diagnose report: {error}"))?
    );
    Ok(ExitCode::from(if failed { 1 } else { 0 }))
}

fn validate_specs(
    options: &ValidationOptions,
    failure_context: usize,
) -> Result<Vec<SpecReport>, String> {
    let selected_specs = select_specs(&options.specs, options.only.as_deref())?;
    let tla2tools = resolve_process_path(&options.tla2tools)?;

    with_validation_workspace(options.workspace_root.clone(), |workspace_root| {
        let mut reports = Vec::with_capacity(selected_specs.len());
        for spec in &selected_specs {
            reports.push(validate_spec(
                spec,
                &options.logs,
                &tla2tools,
                options.tlc_workers,
                failure_context,
                workspace_root,
            )?);
        }
        Ok(reports)
    })
}

fn select_specs(spec_root: &Path, only: Option<&str>) -> Result<Vec<SpecLayout>, String> {
    let specs = discover_specs(spec_root)?;
    let Some(filter) = parse_only_filter(only)? else {
        return Ok(specs);
    };

    let selected = specs
        .into_iter()
        .filter(|spec| filter.contains(&spec.name))
        .collect::<Vec<_>>();
    let known = selected
        .iter()
        .map(|spec| spec.name.clone())
        .collect::<BTreeSet<_>>();
    let missing = filter.difference(&known).cloned().collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(format!("unknown spec filter(s): {}", missing.join(", ")));
    }

    Ok(selected)
}

fn discover_specs(spec_root: &Path) -> Result<Vec<SpecLayout>, String> {
    let entries = fs::read_dir(spec_root).map_err(|error| {
        format!(
            "failed to read spec directory {}: {error}",
            spec_root.display()
        )
    })?;
    let mut specs = BTreeMap::<String, SpecLayout>::new();

    for entry_result in entries {
        let entry = entry_result
            .map_err(|error| format!("failed to read entry in {}: {error}", spec_root.display()))?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|error| {
            format!(
                "failed to determine file type for {}: {error}",
                path.display()
            )
        })?;

        if file_type.is_dir() {
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| format!("non-utf8 spec directory name: {}", path.display()))?;
            let layout = SpecLayout::nested(spec_root, &name);
            if layout.base_spec.exists() {
                specs.entry(name).or_insert(layout);
            }
            continue;
        }

        if !file_type.is_file() || path.extension() != Some(OsStr::new("tla")) {
            continue;
        }

        let Some(stem) = path.file_stem().and_then(OsStr::to_str) else {
            continue;
        };
        if stem.ends_with("Trace") || stem.contains("_TTrace_") {
            continue;
        }

        let name = stem.to_owned();
        specs
            .entry(name.clone())
            .or_insert_with(|| SpecLayout::flat(spec_root, &name));
    }

    Ok(specs.into_values().collect())
}

impl SpecLayout {
    fn nested(spec_root: &Path, name: &str) -> Self {
        let source_dir = spec_root.join(name);
        let config = source_dir.join(format!("{name}.cfg"));
        Self {
            name: name.to_owned(),
            source_dir: source_dir.clone(),
            base_spec: source_dir.join(format!("{name}.tla")),
            trace_spec: source_dir.join(format!("{name}Trace.tla")),
            config: config.exists().then_some(config),
        }
    }

    fn flat(spec_root: &Path, name: &str) -> Self {
        let config = spec_root.join(format!("{name}.cfg"));
        Self {
            name: name.to_owned(),
            source_dir: spec_root.to_path_buf(),
            base_spec: spec_root.join(format!("{name}.tla")),
            trace_spec: spec_root.join(format!("{name}Trace.tla")),
            config: config.exists().then_some(config),
        }
    }

    fn trace_module_name(&self) -> Result<String, String> {
        self.trace_spec
            .file_stem()
            .and_then(OsStr::to_str)
            .map(ToOwned::to_owned)
            .ok_or_else(|| format!("invalid trace spec path {}", self.trace_spec.display()))
    }

    fn trace_config_path(&self) -> Option<PathBuf> {
        let path = self.source_dir.join(format!("{}Trace.cfg", self.name));
        path.exists().then_some(path)
    }

    fn trace_data_module_name(&self) -> String {
        format!("{}TraceData", self.name)
    }

    fn trace_data_module_path(&self, run_dir: &Path) -> PathBuf {
        run_dir.join(format!("{}.tla", self.trace_data_module_name()))
    }

    fn trace_file_path(&self, logs_root: &Path) -> PathBuf {
        logs_root.join(format!("{}.ndjson", self.name))
    }
}

fn validate_spec(
    spec: &SpecLayout,
    logs_root: &Path,
    tla2tools: &Path,
    tlc_workers: usize,
    failure_context: usize,
    workspace_root: &Path,
) -> Result<SpecReport, String> {
    if !spec.trace_spec.exists() {
        return Ok(SpecReport {
            spec: spec.name.clone(),
            status: SpecStatus::Skip,
            message: Some(String::from("trace spec not written yet")),
            trace_length: None,
            tlc_diameter: None,
            trace_file: None,
            trace_spec_file: Some(path_string(&spec.trace_spec)),
            failing_entry: None,
            context: Vec::new(),
            tlc_raw_output: None,
        });
    }

    let trace_file = spec.trace_file_path(logs_root);
    if !trace_file.exists() {
        return Ok(SpecReport {
            spec: spec.name.clone(),
            status: SpecStatus::None,
            message: Some(String::from(
                "no trace file for this spec in the current run",
            )),
            trace_length: None,
            tlc_diameter: None,
            trace_file: Some(path_string(&trace_file)),
            trace_spec_file: Some(path_string(&spec.trace_spec)),
            failing_entry: None,
            context: Vec::new(),
            tlc_raw_output: None,
        });
    }

    let trace_length = count_trace_entries(&trace_file)?;
    let tlc_run = run_tlc(spec, &trace_file, tla2tools, tlc_workers, workspace_root)?;
    let matches_trace = tlc_run.success && tlc_accepts_full_trace(trace_length, tlc_run.diameter);
    let mut report = SpecReport {
        spec: spec.name.clone(),
        status: if matches_trace {
            SpecStatus::Ok
        } else {
            SpecStatus::Fail
        },
        message: if matches_trace {
            None
        } else {
            Some(failure_message(
                trace_length,
                tlc_run.diameter,
                tlc_run.success,
            ))
        },
        trace_length: Some(trace_length),
        tlc_diameter: tlc_run.diameter,
        trace_file: Some(path_string(&trace_file)),
        trace_spec_file: Some(path_string(&spec.trace_spec)),
        failing_entry: None,
        context: Vec::new(),
        tlc_raw_output: Some(tlc_run.raw_output),
    };

    if report.status == SpecStatus::Fail {
        // The TLC diameter is the number of states explored (initial state + accepted events).
        // The first unaccepted event is at (diameter - 1), i.e. the first trace entry that
        // the model could not transition from.  Map to 0-indexed line position directly.
        let failing_index = report
            .tlc_diameter
            .map(|diameter| diameter.saturating_sub(1))
            .unwrap_or(trace_length);
        let window = read_trace_window(&trace_file, failing_index, failure_context)?;
        report.failing_entry = window.failing_entry;
        report.context = window.context;
    }

    Ok(report)
}

/// The `java` binary used to run TLC: `$JAVA_HOME/bin/java` when
/// `JAVA_HOME` is set and points at an executable, otherwise `java` on PATH.
fn java_command() -> Command {
    if let Some(java_home) = env::var_os("JAVA_HOME") {
        let java_binary = PathBuf::from(java_home).join("bin").join("java");
        if java_binary.is_file() {
            return Command::new(java_binary);
        }
    }
    Command::new("java")
}

fn run_tlc(
    spec: &SpecLayout,
    trace_file: &Path,
    tla2tools: &Path,
    tlc_workers: usize,
    workspace_root: &Path,
) -> Result<TlcRun, String> {
    let spec_run_dir = prepare_spec_run_dir(spec, workspace_root)?;
    let generated_trace_data_path = write_trace_data_module(spec, trace_file, &spec_run_dir)?;
    let mut command = java_command();
    command
        .arg("-XX:+UseParallelGC")
        .arg("-jar")
        .arg(tla2tools)
        .arg("-deadlock")
        .arg("-workers")
        .arg(tlc_workers.to_string());
    if let Some(config_path) = spec.trace_config_path().as_ref().or(spec.config.as_ref()) {
        let Some(config_name) = config_path.file_name() else {
            if let Err(error) = fs::remove_file(&generated_trace_data_path) {
                error!("[validate] failed to remove generated trace data: {error}");
            }
            return Err(format!("invalid config path {}", config_path.display()));
        };
        command.arg("-config").arg(config_name);
    }
    command
        .arg(spec.trace_module_name()?)
        .current_dir(&spec_run_dir);

    let output = command.output().map_err(|error| {
        format!(
            "failed to run TLC for spec {} from {}: {error}",
            spec.name,
            spec_run_dir.display()
        )
    });
    let cleanup_result = fs::remove_file(&generated_trace_data_path);
    let output = output?;
    if let Err(error) = cleanup_result {
        return Err(format!(
            "failed to remove generated trace module {}: {error}",
            generated_trace_data_path.display()
        ));
    }

    let raw_output = combine_output(&output);
    Ok(TlcRun {
        success: output.status.success(),
        diameter: parse_tlc_diameter(&raw_output),
        raw_output,
    })
}

fn prepare_spec_run_dir(spec: &SpecLayout, workspace_root: &Path) -> Result<PathBuf, String> {
    let run_dir = workspace_root.join(&spec.name);
    recreate_dir(&run_dir)?;
    copy_spec_sources(&spec.source_dir, &run_dir)?;
    Ok(run_dir)
}

fn copy_spec_sources(source_dir: &Path, run_dir: &Path) -> Result<(), String> {
    let entries = fs::read_dir(source_dir).map_err(|error| {
        format!(
            "failed to read spec source directory {}: {error}",
            source_dir.display()
        )
    })?;
    for entry_result in entries {
        let entry = entry_result.map_err(|error| {
            format!(
                "failed to read entry in spec source directory {}: {error}",
                source_dir.display()
            )
        })?;
        let file_type = entry.file_type().map_err(|error| {
            format!(
                "failed to determine file type for {}: {error}",
                entry.path().display()
            )
        })?;
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        if !matches!(
            path.extension().and_then(OsStr::to_str),
            Some("tla") | Some("cfg")
        ) {
            continue;
        }
        fs::copy(&path, run_dir.join(entry.file_name())).map_err(|error| {
            format!(
                "failed to copy {} into {}: {error}",
                path.display(),
                run_dir.display()
            )
        })?;
    }
    Ok(())
}

fn write_trace_data_module(
    spec: &SpecLayout,
    trace_file: &Path,
    run_dir: &Path,
) -> Result<PathBuf, String> {
    let trace_events = read_trace_events(trace_file)?;
    let named_sets = collect_trace_ids_for_spec(&spec.name, &trace_events);
    let module_path = spec.trace_data_module_path(run_dir);
    let module_contents = render_trace_data_module_for_spec(
        &spec.name,
        &spec.trace_data_module_name(),
        &trace_events,
        &named_sets,
    );
    fs::write(&module_path, module_contents).map_err(|error| {
        format!(
            "failed to write generated trace module {}: {error}",
            module_path.display()
        )
    })?;
    Ok(module_path)
}

fn read_trace_events(path: &Path) -> Result<Vec<TraceEvent>, String> {
    let file = File::open(path)
        .map_err(|error| format!("failed to open trace file {}: {error}", path.display()))?;
    let reader = BufReader::new(file);
    let mut events = Vec::new();

    for (line_index, line_result) in reader.lines().enumerate() {
        let line = line_result
            .map_err(|error| format!("failed to read trace file {}: {error}", path.display()))?;
        let entry = serde_json::from_str::<Value>(&line).map_err(|error| {
            format!(
                "failed to decode NDJSON entry {} from {}: {error}",
                line_index,
                path.display()
            )
        })?;
        let unsupported_fields = trace_update_fields(&entry)?;
        if !unsupported_fields.is_empty() {
            return Err(format!(
                "trace entry {} from {} contains abstract-state update fields ({}) that the current validator does not consume; current in-tree validation is event-based and must be extended before these updates can be treated as checked",
                line_index,
                path.display(),
                unsupported_fields.join(", ")
            ));
        }
        let event = entry
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let event_args = entry
            .get("event_args")
            .and_then(Value::as_array)
            .map(|args| {
                args.iter()
                    .map(|arg| {
                        arg.as_str()
                            .map(ToOwned::to_owned)
                            .unwrap_or_else(|| arg.to_string())
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        events.push(TraceEvent { event, event_args });
    }

    Ok(events)
}

fn trace_update_fields(entry: &Value) -> Result<Vec<String>, String> {
    let object = entry
        .as_object()
        .ok_or_else(|| String::from("trace entry must be a JSON object"))?;
    let mut fields = object
        .keys()
        .filter(|key| !TRACE_METADATA_FIELDS.contains(&key.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    fields.sort();
    Ok(fields)
}

fn collect_trace_ids_for_spec(
    spec_name: &str,
    trace_events: &[TraceEvent],
) -> BTreeMap<String, BTreeSet<String>> {
    match spec_name {
        "Navigation" => collect_navigation_trace_ids(trace_events),
        "RenderingOpportunity" => collect_rendering_opportunity_trace_ids(trace_events),
        "MessagePort" => collect_message_port_trace_ids(trace_events),
        _ => BTreeMap::new(),
    }
}

/// The id universes of the MessagePortExtraFG model derived from the
/// recorded trace: every port id, event loop id, and message id referenced
/// by a MessagePort trace event.
fn collect_message_port_trace_ids(
    trace_events: &[TraceEvent],
) -> BTreeMap<String, BTreeSet<String>> {
    let mut port_ids = BTreeSet::new();
    let mut event_loop_ids = BTreeSet::new();
    let mut message_ids = BTreeSet::new();

    for event in trace_events {
        match event.event.as_str() {
            "NewChannel" => {
                if let Some(port1) = event.event_args.first() {
                    port_ids.insert(port1.clone());
                }
                if let Some(port2) = event.event_args.get(1) {
                    port_ids.insert(port2.clone());
                }
                if let Some(el) = event.event_args.get(2) {
                    event_loop_ids.insert(el.clone());
                }
            }
            "PostMessage" => {
                if let Some(src) = event.event_args.first() {
                    port_ids.insert(src.clone());
                }
                if let Some(mid) = event.event_args.get(2) {
                    message_ids.insert(mid.clone());
                }
            }
            "RouteMessage" => {
                // The user agent traces [kind, tgt] (and the message id as a
                // third argument for "Single" items); the target port id is
                // the second argument.
                if let Some(tgt) = event.event_args.get(1) {
                    port_ids.insert(tgt.clone());
                }
                if let Some(mid) = event.event_args.get(2) {
                    message_ids.insert(mid.clone());
                }
            }
            "ReceiveMessage" => {
                // The content process traces [port, el, message-id]: the
                // popped message is the third argument.
                if let Some(port) = event.event_args.first() {
                    port_ids.insert(port.clone());
                }
                if let Some(el) = event.event_args.get(1) {
                    event_loop_ids.insert(el.clone());
                }
                if let Some(mid) = event.event_args.get(2) {
                    message_ids.insert(mid.clone());
                }
            }
            "Transfer" | "TransferReceive" => {
                if let Some(port) = event.event_args.first() {
                    port_ids.insert(port.clone());
                }
                if let Some(el) = event.event_args.get(1) {
                    event_loop_ids.insert(el.clone());
                }
            }
            "RunTask" => {
                if let Some(el) = event.event_args.first() {
                    event_loop_ids.insert(el.clone());
                }
                if let Some(port) = event.event_args.get(1) {
                    port_ids.insert(port.clone());
                }
            }
            _ => {}
        }
    }

    // PostMessage's third argument and RouteMessage's third argument are
    // message ids; also collect them from those events' arg positions.
    for event in trace_events {
        if event.event.as_str() == "PostMessage"
            && let Some(mid) = event.event_args.get(2)
        {
            message_ids.insert(mid.clone());
        }
    }

    let mut sets = BTreeMap::new();
    sets.insert(String::from("TracePortIDs"), port_ids);
    sets.insert(String::from("TraceEventLoopIDs"), event_loop_ids);
    sets.insert(String::from("TraceMessageIDs"), message_ids);
    sets
}

fn collect_navigation_trace_ids(trace_events: &[TraceEvent]) -> BTreeMap<String, BTreeSet<String>> {
    let mut nav_ids = BTreeSet::new();
    let mut nk_ids = BTreeSet::new();
    let mut group_ids = BTreeSet::new();
    let mut cluster_ids = BTreeSet::new();
    let mut site_ids = BTreeSet::new();
    let mut origin_ids = BTreeSet::new();
    let mut document_ids = BTreeSet::new();

    for event in trace_events {
        let args = &event.event_args;
        let mut insert_nav = |position: usize| {
            if let Some(value) = args.get(position) {
                nav_ids.insert(value.clone());
            }
        };
        let mut insert_group = |position: usize| {
            if let Some(value) = args.get(position) {
                group_ids.insert(value.clone());
            }
        };
        let mut insert_cluster = |position: usize| {
            if let Some(value) = args.get(position) {
                cluster_ids.insert(value.clone());
            }
        };
        let mut insert_site = |position: usize| {
            if let Some(value) = args.get(position) {
                site_ids.insert(value.clone());
            }
        };
        let mut insert_origin = |position: usize| {
            if let Some(value) = args.get(position) {
                origin_ids.insert(value.clone());
            }
        };
        let mut insert_document = |position: usize| {
            if let Some(value) = args.get(position) {
                document_ids.insert(value.clone());
            }
        };
        match event.event.as_str() {
            // ContentCreateChildNavigable(navigable, parent, origin, site)
            "ContentCreateChildNavigable" => {
                insert_nav(0);
                insert_nav(1);
                insert_origin(2);
                insert_site(3);
            }
            // ContentCreateTopLevelNavigable(navigable, opener-or-none, origin, site)
            "ContentCreateTopLevelNavigable" => {
                insert_nav(0);
                insert_origin(2);
                insert_site(3);
            }
            // UserAgentCreateNavigable(navigable, group, cluster, origin, site)
            "UserAgentCreateNavigable" => {
                insert_nav(0);
                insert_group(1);
                insert_cluster(2);
                insert_origin(3);
                insert_site(4);
            }
            // UserAgentCompleteNavigableCreation(navigable, group, cluster)
            "UserAgentCompleteNavigableCreation" => {
                insert_nav(0);
                insert_group(1);
                insert_cluster(2);
            }
            "ContentCompleteNavigableCreation" => {
                insert_nav(0);
            }
            // ReuseActiveWindow(navigation, navigable, document, group, cluster, origin, site)
            // ObtainSimilarOriginWindowAgent(navigation, navigable, document, group, cluster, origin, site)
            "ReuseActiveWindow" | "ObtainSimilarOriginWindowAgent" => {
                if let Some(navigation_id) = args.first() {
                    nk_ids.insert(navigation_id.clone());
                }
                insert_nav(1);
                insert_document(2);
                insert_group(3);
                insert_cluster(4);
                insert_origin(5);
                insert_site(6);
            }
            // FinalizeCrossDocumentNavigation(navigation, document)
            "FinalizeCrossDocumentNavigation" => {
                if let Some(navigation_id) = args.first() {
                    nk_ids.insert(navigation_id.clone());
                }
                insert_document(1);
            }
            // ParsingDone(document)
            // DomContentLoaded(document)
            // NothingDelaysLoad(document)
            // DocumentLoad(document)
            "ParsingDone" | "DomContentLoaded" | "NothingDelaysLoad" | "DocumentLoad" => {
                insert_document(0);
            }
            "Navigate" => {
                if let Some(navigation_id) = args.first() {
                    nk_ids.insert(navigation_id.clone());
                }
                insert_nav(1);
            }
            "SetOngoingNavigation" => {
                if let Some(navigation_id) = args.first() {
                    nk_ids.insert(navigation_id.clone());
                }
            }
            "StepsToFireBeforeUnload" => {
                insert_nav(0);
                if let Some(navigation_id) = args.get(1) {
                    nk_ids.insert(navigation_id.clone());
                }
            }
            "CheckIfUnloadingIsCanceled" => {
                if let Some(navigation_id) = args.first() {
                    nk_ids.insert(navigation_id.clone());
                }
            }
            // AbandonNavigation(navigation)
            "AbandonNavigation" => {
                if let Some(navigation_id) = args.first() {
                    nk_ids.insert(navigation_id.clone());
                }
            }
            _ => {}
        }
    }

    let mut sets = BTreeMap::new();
    sets.insert(String::from("TraceNavIDs"), nav_ids);
    sets.insert(String::from("TraceNkIDs"), nk_ids);
    sets.insert(String::from("TraceGroupIDs"), group_ids);
    sets.insert(String::from("TraceClusterIDs"), cluster_ids);
    sets.insert(String::from("TraceSiteIDs"), site_ids);
    sets.insert(String::from("TraceOriginIDs"), origin_ids);
    sets.insert(String::from("TraceDocIDs"), document_ids);
    sets
}

fn collect_rendering_opportunity_trace_ids(
    trace_events: &[TraceEvent],
) -> BTreeMap<String, BTreeSet<String>> {
    // The frame universe: every frame id referenced by a rendering event or
    // created by a CreateFrame event (which is the navigation path's
    // graphics-side effect, traced for this spec too). The parent of each
    // frame travels in the CreateFrame event args, so no separate
    // hierarchy map is needed: the trace model grows the frame set with
    // each CreateFrame event.
    let mut frame_ids = BTreeSet::new();

    for event in trace_events {
        match event.event.as_str() {
            "CreateFrame" => {
                if let Some(frame_id) = event.event_args.first() {
                    frame_ids.insert(frame_id.clone());
                }
                if let Some(parent_id) = event.event_args.get(1) {
                    frame_ids.insert(parent_id.clone());
                }
            }
            "NoteUiStateUpdate"
            | "RenderingOpportunity"
            | "RenderStarted"
            | "UpdateTheRendering"
            | "FrameStored"
            | "GraphicsComputed"
            | "Deadline"
            | "OutOfBandComputed"
            | "FrameDropped"
            | "MissedFrame" => {
                if let Some(frame_id) = event.event_args.first() {
                    frame_ids.insert(frame_id.clone());
                }
            }
            _ => {}
        }
    }

    let mut sets = BTreeMap::new();
    sets.insert(String::from("TraceFrame"), frame_ids);
    sets
}

fn render_trace_data_module_for_spec(
    spec_name: &str,
    module_name: &str,
    trace_events: &[TraceEvent],
    named_sets: &BTreeMap<String, BTreeSet<String>>,
) -> String {
    let trace_entries = if trace_events.is_empty() {
        String::from("<<>>")
    } else {
        let entries = trace_events
            .iter()
            .map(render_trace_event)
            .collect::<Vec<_>>()
            .join(",\n    ");
        format!("<<\n    {entries}\n>>")
    };

    match spec_name {
        "Navigation" => render_navigation_trace_module(module_name, &trace_entries, named_sets),
        "RenderingOpportunity" => {
            render_rendering_opportunity_trace_module(module_name, &trace_entries, named_sets)
        }
        "IndexedDB" => render_indexeddb_trace_module(module_name, trace_events),
        "FileSystem" => render_file_system_trace_module(module_name, trace_events),
        _ => {
            let mut result = format!(
                "------------------------- MODULE {module_name} -------------------------\n\\* Generated by verification from the current NDJSON trace.\nTrace == {trace_entries}\n"
            );
            for (set_name, values) in named_sets {
                result.push_str(&format!("\n{set_name} == {}\n", render_string_set(values)));
            }
            result.push_str(
                "\n=============================================================================\n",
            );
            result
        }
    }
}

fn render_navigation_trace_module(
    module_name: &str,
    trace_entries: &str,
    named_sets: &BTreeMap<String, BTreeSet<String>>,
) -> String {
    let render = |name: &str| {
        named_sets
            .get(name)
            .map(render_string_set)
            .unwrap_or_else(|| String::from("{}"))
    };
    format!(
        "------------------------- MODULE {module_name} -------------------------\n\\* Generated by verification from the current NDJSON trace.\nTrace == {trace_entries}\n\nTraceNavIDs == {}\n\nTraceNkIDs == {}\n\nTraceGroupIDs == {}\n\nTraceClusterIDs == {}\n\nTraceSiteIDs == {}\n\nTraceOriginIDs == {}\n\nTraceDocIDs == {}\n\n=============================================================================\n",
        render("TraceNavIDs"),
        render("TraceNkIDs"),
        render("TraceGroupIDs"),
        render("TraceClusterIDs"),
        render("TraceSiteIDs"),
        render("TraceOriginIDs"),
        render("TraceDocIDs"),
    )
}

fn render_rendering_opportunity_trace_module(
    module_name: &str,
    trace_entries: &str,
    named_sets: &BTreeMap<String, BTreeSet<String>>,
) -> String {
    let trace_frame = named_sets
        .get("TraceFrame")
        .map(render_string_set)
        .unwrap_or_else(|| String::from("{}"));

    // TLC2 resolves operator definitions in order of appearance (no forward
    // references), so TraceNone and TraceFrame must precede any operator
    // that uses them.
    format!(
        "------------------------- MODULE {module_name} -------------------------\n\\* Generated by verification from the current NDJSON trace.\nTrace == {trace_entries}\n\nTraceFrame == {trace_frame}\n\nTraceNoParent == \"NOPARENT\"\n\nTraceBufferCount == 2\n\nTraceCommandDepth == 8\n\n=============================================================================\n",
    )
}

enum FileSystemTraceArg {
    String(String),
    Int(i64),
    Bool(bool),
}

impl FileSystemTraceArg {
    fn render(&self) -> String {
        match self {
            Self::String(value) => render_tla_string(value),
            Self::Int(value) => value.to_string(),
            Self::Bool(value) => String::from(if *value { "TRUE" } else { "FALSE" }),
        }
    }
}

#[derive(Default)]
struct FileSystemTraceState {
    environments: BTreeSet<String>,
    workers: BTreeSet<String>,
    names: BTreeSet<String>,
    values: BTreeSet<String>,
    entry_ids: BTreeMap<String, u64>,
    writable_ids: BTreeMap<String, u64>,
    access_ids: BTreeMap<String, u64>,
    read_stream_ids: BTreeMap<String, u64>,
    next_entry: u64,
    next_writable: u64,
    next_access: u64,
    next_read_stream: u64,
    promise_calls: usize,
    sync_calls: usize,
    created_entries: usize,
    created_writables: usize,
    created_accesses: usize,
    get_file_calls: usize,
    get_stream_calls: usize,
    unloads: usize,
    write_actions: usize,
}

impl FileSystemTraceState {
    fn remember_environment(&mut self, event: &TraceEvent) {
        if let Some(environment) = event.event_args.first() {
            self.environments.insert(environment.clone());
        }
    }

    fn next_id(map: &mut BTreeMap<String, u64>, next: &mut u64, code_id: &str) -> u64 {
        *map.entry(code_id.to_owned()).or_insert_with(|| {
            *next += 1;
            *next
        })
    }
}

fn render_file_system_trace_module(module_name: &str, trace_events: &[TraceEvent]) -> String {
    let mut state = FileSystemTraceState::default();
    for event in trace_events {
        state.remember_environment(event);
        let args = &event.event_args;
        let arg = |position: usize| args.get(position).map(String::as_str).unwrap_or("");
        match event.event.as_str() {
            "StorageManagerGetDirectory" => state.promise_calls += 1,
            "FileSystemDirectoryHandleGetFileHandle" | "FileSystemDirectoryHandleRemoveEntry" => {
                state.names.insert(arg(1).to_owned());
                state.promise_calls += 1;
            }
            "FileSystemFileHandleCreateWritable" => {
                state.names.insert(arg(1).to_owned());
                state.promise_calls += 1;
            }
            "WriteAChunkWithBufferSource" => {
                state.values.insert(arg(2).to_owned());
                state.promise_calls += 1;
                state.write_actions += 1;
            }
            "WriteAChunkWithFile" => {
                state.promise_calls += 1;
                state.write_actions += 1;
            }
            "WriteCopyChunk" => {
                if let Some(value) = args.get(2) {
                    state.values.insert(value.clone());
                }
            }
            "CloseAlgorithm" => state.promise_calls += 1,
            "FileSystemFileHandleCreateSyncAccessHandle" => {
                state.names.insert(arg(1).to_owned());
                state.workers.insert(arg(0).to_owned());
                state.promise_calls += 1;
            }
            "FileSystemSyncAccessHandleRead"
            | "FileSystemSyncAccessHandleWrite"
            | "FileSystemSyncAccessHandleClose" => {
                state.workers.insert(arg(0).to_owned());
                state.sync_calls += 1;
                if event.event != "FileSystemSyncAccessHandleClose" {
                    state.promise_calls += 1;
                }
                if event.event == "FileSystemSyncAccessHandleWrite" {
                    state.values.insert(arg(2).to_owned());
                }
            }
            "FileSystemFileHandleGetFile" => {
                state.names.insert(arg(1).to_owned());
                state.promise_calls += 1;
                state.get_file_calls += 1;
            }
            "BlobGetStream" => {
                if let Some(stream_id) = args.get(3) {
                    FileSystemTraceState::next_id(
                        &mut state.read_stream_ids,
                        &mut state.next_read_stream,
                        stream_id,
                    );
                }
                state.get_stream_calls += 1;
            }
            "GetFileHandleSteps" => {
                let created = arg(1);
                if !created.is_empty() && created != "0" {
                    FileSystemTraceState::next_id(
                        &mut state.entry_ids,
                        &mut state.next_entry,
                        created,
                    );
                    state.created_entries += 1;
                }
            }
            "CreateWritableSteps" => {
                let stream_id = arg(1);
                if !stream_id.is_empty() && stream_id != "0" {
                    FileSystemTraceState::next_id(
                        &mut state.writable_ids,
                        &mut state.next_writable,
                        stream_id,
                    );
                    state.created_writables += 1;
                }
            }
            "CreateSyncAccessHandleSteps" => {
                let access_id = arg(1);
                if !access_id.is_empty() && access_id != "0" {
                    FileSystemTraceState::next_id(
                        &mut state.access_ids,
                        &mut state.next_access,
                        access_id,
                    );
                    state.created_accesses += 1;
                }
            }
            "Unload" => state.unloads += 1,
            _ => {}
        }
    }

    let rendered_events = trace_events
        .iter()
        .map(|event| render_file_system_trace_event(event, &state))
        .collect::<Vec<_>>();
    let trace_entries = if rendered_events.is_empty() {
        String::from("<<>>")
    } else {
        format!("<<\n    {}\n>>", rendered_events.join(",\n    "))
    };

    let mut environments = state.environments.clone();
    if environments.is_empty() {
        environments.insert(String::from("e1"));
    }
    let mut names = state.names.clone();
    if names.is_empty() {
        names.insert(String::from("a"));
    }
    let mut values = state.values.clone();
    if values.is_empty() {
        values.insert(String::from("v1"));
    }
    let max_entries = (state.created_entries + 1).max(2);
    let max_promises = (state.promise_calls + 2).max(2);
    let max_sync_calls = (state.sync_calls + 2).max(2);
    let max_writables = (state.created_writables + 1).max(2);
    let max_access_handles = (state.created_accesses + 1).max(2);
    let max_files = (state.get_file_calls + 1).max(2);
    let max_streams = (state.get_stream_calls + 1).max(2);
    let max_unloads = (state.unloads + 1).max(2);
    let max_length = (state.write_actions + 2).max(2);

    format!(
        "------------------------- MODULE {module_name} -------------------------\n\\* Generated by verification from the current NDJSON trace.\nTrace == {trace_entries}\n\nTraceEnvironments == {}\n\nTraceWorkers == {}\n\nTraceNames == {}\n\nTraceValues == {}\n\nTraceMaxLength == {max_length}\n\nTraceMaxEntries == {max_entries}\n\nTraceMaxPromises == {max_promises}\n\nTraceMaxSyncCalls == {max_sync_calls}\n\nTraceMaxWritables == {max_writables}\n\nTraceMaxAccessHandles == {max_access_handles}\n\nTraceMaxFiles == {max_files}\n\nTraceMaxStreams == {max_streams}\n\nTraceMaxUnloads == {max_unloads}\n\n=============================================================================\n",
        render_string_set(&environments),
        render_string_set(&state.workers),
        render_string_set(&names),
        render_string_set(&values),
    )
}

fn render_file_system_trace_event(event: &TraceEvent, state: &FileSystemTraceState) -> String {
    let args = &event.event_args;
    let raw = |position: usize| args.get(position).map(String::as_str).unwrap_or("");
    let environment = || FileSystemTraceArg::String(raw(0).to_owned());
    let text = |position: usize| FileSystemTraceArg::String(raw(position).to_owned());
    let boolean = |position: usize| FileSystemTraceArg::Bool(matches!(raw(position), "true" | "1"));
    let integer = |position: usize| FileSystemTraceArg::Int(raw(position).parse().unwrap_or(0));
    let mapped_or_zero = |map: &BTreeMap<String, u64>, position: usize| {
        let value = raw(position);
        if value.is_empty() || value == "0" {
            FileSystemTraceArg::Int(0)
        } else {
            FileSystemTraceArg::Int(map.get(value).copied().unwrap_or(0) as i64)
        }
    };
    let rendered_args = match event.event.as_str() {
        "StorageManagerGetDirectory"
        | "GetDirectorySteps"
        | "RemoveEntrySteps"
        | "WriteAChunkSteps"
        | "AbortAlgorithmSteps"
        | "ReadSteps"
        | "WriteSteps"
        | "CloseSteps"
        | "GetFileSteps"
        | "GetStreamSteps"
        | "RunTask"
        | "ResumeWorker"
        | "Unload"
        | "ReleaseEnvironment" => vec![environment()],
        "FileSystemDirectoryHandleGetFileHandle" => {
            vec![environment(), text(1), boolean(2)]
        }
        "FileSystemDirectoryHandleRemoveEntry"
        | "FileSystemFileHandleGetFile"
        | "FileSystemFileHandleCreateSyncAccessHandle" => vec![environment(), text(1)],
        "FileSystemFileHandleCreateWritable" => vec![environment(), text(1), boolean(2)],
        "WriteAChunkWithBufferSource" => {
            vec![
                environment(),
                mapped_or_zero(&state.writable_ids, 1),
                text(2),
            ]
        }
        "WriteAChunkWithFile" => vec![
            environment(),
            mapped_or_zero(&state.writable_ids, 1),
            mapped_or_zero(&state.entry_ids, 2),
            integer(3),
        ],
        "WriteCopyChunk" => vec![
            environment(),
            mapped_or_zero(&state.writable_ids, 1),
            text(2),
        ],
        "CloseAlgorithm" | "WriteAChunkRejectedInScript" | "WritableStreamAbort" => {
            vec![environment(), mapped_or_zero(&state.writable_ids, 1)]
        }
        "CancelStream" => vec![environment(), mapped_or_zero(&state.read_stream_ids, 1)],
        "FileSystemSyncAccessHandleRead" | "FileSystemSyncAccessHandleClose" => {
            vec![environment(), mapped_or_zero(&state.access_ids, 1)]
        }
        "FileSystemSyncAccessHandleWrite" => {
            vec![environment(), mapped_or_zero(&state.access_ids, 1), text(2)]
        }
        "BlobGetStream" => vec![
            environment(),
            mapped_or_zero(&state.entry_ids, 1),
            integer(2),
            mapped_or_zero(&state.read_stream_ids, 3),
        ],
        "GetFileHandleSteps" => vec![environment(), mapped_or_zero(&state.entry_ids, 1)],
        "CreateWritableSteps" => vec![environment(), mapped_or_zero(&state.writable_ids, 1)],
        "CreateSyncAccessHandleSteps" => vec![environment(), mapped_or_zero(&state.access_ids, 1)],
        "CloseAlgorithmSteps" => vec![environment(), boolean(1)],
        "ReadChunk" => vec![environment(), mapped_or_zero(&state.read_stream_ids, 1)],
        _ => args
            .iter()
            .map(|argument| FileSystemTraceArg::String(argument.clone()))
            .collect(),
    };
    let rendered_args = rendered_args
        .iter()
        .map(FileSystemTraceArg::render)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "[event |-> {}, event_args |-> <<{rendered_args}>>]",
        render_tla_string(&event.event)
    )
}

fn render_indexeddb_trace_module(module_name: &str, trace_events: &[TraceEvent]) -> String {
    let translated_events = translate_indexeddb_trace_ids(trace_events);
    let entries = if translated_events.is_empty() {
        String::from("<<>>")
    } else {
        let rendered = translated_events
            .iter()
            .map(render_indexeddb_trace_event)
            .collect::<Vec<_>>()
            .join(",\n    ");
        format!("<<\n    {rendered}\n>>")
    };
    let mut environments = BTreeSet::new();
    for event in trace_events {
        let position = match event.event.as_str() {
            "IDBFactoryOpen" | "IDBFactoryDeleteDatabase" | "IDBFactoryDatabases" => Some(1),
            "RunNextTask"
            | "ReturnFromHandler"
            | "FireUpgradeNeededEvent"
            | "FireEventAtOpenRequest"
            | "FireVersionChangeEvent"
            | "FireASuccessEvent"
            | "FireAnErrorEvent"
            | "FireAbortErrorAtRequest"
            | "AbortTransactionSteps"
            | "FireCompleteEvent"
            | "FireAbortEvent"
            | "FireCloseEvent"
            | "SettlePromise"
            | "ReturnFromUpgradeNeededHandler"
            | "ReturnFromVersionChangeHandler"
            | "ReturnFromSuccessHandler"
            | "ReturnFromErrorHandler"
            | "ReturnFromCompleteHandler"
            | "ReturnFromAbortHandler"
            | "ReturnFromOtherHandler" => Some(0),
            _ => None,
        };
        if let Some(environment) = position.and_then(|position| event.event_args.get(position)) {
            environments.insert(environment.clone());
        }
    }
    if environments.is_empty() {
        environments.insert(String::from("e1"));
    }
    let environments = render_string_set(&environments);
    let max_open_requests = trace_events
        .iter()
        .filter(|event| {
            matches!(
                event.event.as_str(),
                "IDBFactoryOpen" | "IDBFactoryDeleteDatabase"
            )
        })
        .count()
        .max(2);
    let max_transactions = trace_events
        .iter()
        .filter(|event| {
            matches!(
                event.event.as_str(),
                "IDBDatabaseTransaction" | "UpgradeADatabase"
            )
        })
        .count()
        .max(2);
    let max_requests = trace_events
        .iter()
        .filter(|event| event.event == "AsynchronouslyExecuteRequest")
        .count()
        .max(2);
    let max_promises = trace_events
        .iter()
        .filter(|event| event.event == "IDBFactoryDatabases")
        .count()
        .max(2);
    let max_schema_changes = trace_events
        .iter()
        .filter(|event| {
            matches!(
                event.event.as_str(),
                "IDBDatabaseCreateObjectStore"
                    | "IDBDatabaseDeleteObjectStore"
                    | "IDBObjectStoreCreateIndex"
                    | "IDBObjectStoreDeleteIndex"
                    | "IDBObjectStoreRename"
                    | "IDBIndexRename"
            )
        })
        .count()
        .max(2);
    let max_queue_length = trace_events.len().max(16);
    format!(
        "------------------------- MODULE {module_name} -------------------------\n\\* Generated by verification from the current NDJSON trace.\nTrace == {entries}\n\nTraceEnvironments == {environments}\n\nTraceStorageKeys == {{\"k1\", \"k2\"}}\n\nTraceDatabaseNames == {{\"d1\", \"d2\", \"d3\"}}\n\nTraceStoreNames == {{\"s1\", \"s2\"}}\n\nTraceIndexNames == {{\"i1\", \"i2\"}}\n\nTraceMaxOpenRequests == {max_open_requests}\n\nTraceMaxTransactions == {max_transactions}\n\nTraceMaxRequests == {max_requests}\n\nTraceMaxPromises == {max_promises}\n\nTraceMaxVersion == 4\n\nTraceMaxQueueLength == {max_queue_length}\n\nTraceMaxSchemaChanges == {max_schema_changes}\n\n=============================================================================\n"
    )
}

fn translate_indexeddb_trace_ids(trace_events: &[TraceEvent]) -> Vec<TraceEvent> {
    let mut open_ids = BTreeMap::new();
    let mut request_ids = BTreeMap::new();
    let mut transaction_ids = BTreeMap::new();
    let mut promise_ids = BTreeMap::new();
    let mut next_open = 1u64;
    let mut next_request = 1u64;
    let mut next_transaction = 1u64;
    let mut next_promise = 1u64;
    trace_events
        .iter()
        .map(|event| {
            let mut args = event.event_args.clone();
            match event.event.as_str() {
                "IDBFactoryOpen" | "IDBFactoryDeleteDatabase" => {
                    map_indexeddb_trace_arg(&mut args, 0, &mut open_ids, &mut next_open)
                }
                "IDBFactoryDatabases" => {
                    map_indexeddb_trace_arg(&mut args, 0, &mut promise_ids, &mut next_promise)
                }
                "IDBDatabaseTransaction" => {
                    map_indexeddb_trace_arg(
                        &mut args,
                        0,
                        &mut transaction_ids,
                        &mut next_transaction,
                    );
                    map_indexeddb_trace_arg(&mut args, 1, &mut open_ids, &mut next_open);
                }
                "IDBDatabaseClose"
                | "CloseADatabaseConnection"
                | "ForceCloseADatabaseConnection" => {
                    map_indexeddb_trace_arg(&mut args, 0, &mut open_ids, &mut next_open)
                }
                "IDBDatabaseCreateObjectStore"
                | "IDBDatabaseDeleteObjectStore"
                | "IDBObjectStoreCreateIndex"
                | "IDBObjectStoreDeleteIndex"
                | "IDBObjectStoreRename"
                | "IDBIndexRename"
                | "IDBTransactionCommit"
                | "IDBTransactionAbort"
                | "AutomaticallyCommitATransaction"
                | "CleanupATransaction"
                | "ExecuteRequest"
                | "StartATransaction"
                | "WriteOutstandingChanges" => map_indexeddb_trace_arg(
                    &mut args,
                    0,
                    &mut transaction_ids,
                    &mut next_transaction,
                ),
                "AsynchronouslyExecuteRequest" => {
                    map_indexeddb_trace_arg(&mut args, 0, &mut request_ids, &mut next_request);
                    map_indexeddb_trace_arg(
                        &mut args,
                        1,
                        &mut transaction_ids,
                        &mut next_transaction,
                    );
                }
                "DispatchExecuteRequest" => {
                    map_indexeddb_trace_arg(
                        &mut args,
                        0,
                        &mut transaction_ids,
                        &mut next_transaction,
                    );
                    map_indexeddb_trace_arg(&mut args, 1, &mut request_ids, &mut next_request);
                }
                "AsynchronouslyExecuteRequestAgain" => {
                    map_indexeddb_trace_arg(&mut args, 0, &mut request_ids, &mut next_request)
                }
                "DescribeDatabase"
                | "CompleteDescribeDatabase"
                | "OpenADatabaseConnection"
                | "DeleteADatabase"
                | "WaitForAllEventsToBeFired"
                | "WaitForUpgradeTransactionToFinish"
                | "FinishDeletingADatabase" => {
                    map_indexeddb_trace_arg(&mut args, 0, &mut open_ids, &mut next_open)
                }
                "UpgradeADatabase" => {
                    map_indexeddb_trace_arg(&mut args, 0, &mut open_ids, &mut next_open);
                    map_indexeddb_trace_arg(
                        &mut args,
                        1,
                        &mut transaction_ids,
                        &mut next_transaction,
                    );
                }
                _ => {}
            }
            TraceEvent {
                event: event.event.clone(),
                event_args: args,
            }
        })
        .collect()
}

fn map_indexeddb_trace_arg(
    args: &mut [String],
    position: usize,
    ids: &mut BTreeMap<String, u64>,
    next: &mut u64,
) {
    let Some(arg) = args.get_mut(position) else {
        return;
    };
    let id = *ids.entry(arg.clone()).or_insert_with(|| {
        let id = *next;
        *next += 1;
        id
    });
    *arg = id.to_string();
}

fn render_indexeddb_trace_event(event: &TraceEvent) -> String {
    let int_positions: &[usize] = match event.event.as_str() {
        "IDBFactoryOpen" => &[0, 3],
        "IDBFactoryDeleteDatabase" => &[0],
        "IDBFactoryDatabases" => &[0],
        "IDBDatabaseTransaction" => &[0, 1],
        "IDBDatabaseClose" => &[0],
        "IDBDatabaseCreateObjectStore" | "IDBDatabaseDeleteObjectStore" => &[0],
        "IDBObjectStoreCreateIndex"
        | "IDBObjectStoreDeleteIndex"
        | "IDBObjectStoreRename"
        | "IDBIndexRename" => &[0],
        "IDBTransactionCommit" | "IDBTransactionAbort" => &[0],
        "AsynchronouslyExecuteRequest" => &[0, 1],
        "AsynchronouslyExecuteRequestAgain" => &[0],
        "DispatchExecuteRequest" => &[0, 1],
        "ExecuteRequest" => &[0],
        "DescribeDatabase"
        | "CompleteDescribeDatabase"
        | "OpenADatabaseConnection"
        | "DeleteADatabase"
        | "WaitForAllEventsToBeFired"
        | "WaitForUpgradeTransactionToFinish"
        | "FinishDeletingADatabase"
        | "ForceCloseADatabaseConnection"
        | "CloseADatabaseConnection"
        | "StartATransaction"
        | "WriteOutstandingChanges"
        | "AutomaticallyCommitATransaction"
        | "CleanupATransaction" => &[0],
        "UpgradeADatabase" => &[0, 1],
        _ => &[],
    };
    let rendered_args = event
        .event_args
        .iter()
        .enumerate()
        .map(|(position, arg)| {
            if event.event == "IDBDatabaseTransaction" && position == 3 {
                render_scope_set(arg)
            } else if int_positions.contains(&position) {
                arg.parse::<i64>()
                    .map(|value| value.to_string())
                    .unwrap_or_else(|_| render_tla_string(arg))
            } else {
                render_tla_string(arg)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "[event |-> {}, event_args |-> <<{rendered_args}>>]",
        render_tla_string(&event.event)
    )
}

fn render_scope_set(value: &str) -> String {
    if value.is_empty() {
        return String::from("{}");
    }
    let names = value
        .split(',')
        .map(render_tla_string)
        .collect::<Vec<_>>()
        .join(", ");
    format!("{{{names}}}")
}

fn render_trace_event(event: &TraceEvent) -> String {
    format!(
        "[event |-> {}, event_args |-> {}]",
        render_tla_string(&event.event),
        render_string_sequence(&event.event_args)
    )
}

fn render_string_set(values: &BTreeSet<String>) -> String {
    if values.is_empty() {
        return String::from("{}");
    }

    let rendered = values
        .iter()
        .map(|value| render_tla_string(value))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{{{rendered}}}")
}

fn render_string_sequence(values: &[String]) -> String {
    if values.is_empty() {
        return String::from("<<>>");
    }

    let rendered = values
        .iter()
        .map(|value| render_tla_string(value))
        .collect::<Vec<_>>()
        .join(", ");
    format!("<<{rendered}>>")
}

fn render_tla_string(value: &str) -> String {
    let mut rendered = String::with_capacity(value.len() + 2);
    rendered.push('"');
    for character in value.chars() {
        match character {
            '\\' => rendered.push_str("\\\\"),
            '"' => rendered.push_str("\\\""),
            '\n' => rendered.push_str("\\n"),
            '\r' => rendered.push_str("\\r"),
            '\t' => rendered.push_str("\\t"),
            _ => rendered.push(character),
        }
    }
    rendered.push('"');
    rendered
}

fn count_trace_entries(path: &Path) -> Result<usize, String> {
    let file = File::open(path)
        .map_err(|error| format!("failed to open trace file {}: {error}", path.display()))?;
    let reader = BufReader::new(file);
    let mut count = 0usize;
    for line in reader.lines() {
        line.map_err(|error| format!("failed to read trace file {}: {error}", path.display()))?;
        count += 1;
    }
    Ok(count)
}

fn read_trace_window(
    path: &Path,
    index: usize,
    context_size: usize,
) -> Result<TraceWindow, String> {
    let file = File::open(path)
        .map_err(|error| format!("failed to open trace file {}: {error}", path.display()))?;
    let reader = BufReader::new(file);
    let mut context = VecDeque::with_capacity(context_size);
    let mut failing_entry = None;

    for (line_index, line_result) in reader.lines().enumerate() {
        let line = line_result
            .map_err(|error| format!("failed to read trace file {}: {error}", path.display()))?;
        let entry = serde_json::from_str::<Value>(&line).map_err(|error| {
            format!(
                "failed to decode NDJSON entry {} from {}: {error}",
                line_index,
                path.display()
            )
        })?;
        if line_index < index {
            if context_size > 0 {
                if context.len() == context_size {
                    context.pop_front();
                }
                context.push_back(entry);
            }
            continue;
        }

        if line_index == index {
            failing_entry = Some(entry);
            break;
        }
    }

    Ok(TraceWindow {
        failing_entry,
        context: context.into_iter().collect(),
    })
}

fn build_diagnose_report(spec: &SpecLayout, report: SpecReport) -> Result<DiagnoseReport, String> {
    let failing_entry = report.failing_entry.clone();
    let source_file = failing_entry
        .as_ref()
        .and_then(|entry| entry.get("source_file"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let source_line = failing_entry
        .as_ref()
        .and_then(|entry| entry.get("source_line"))
        .and_then(Value::as_u64);
    let trace_event = failing_entry
        .as_ref()
        .and_then(|entry| entry.get("event"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let naming_mismatch = match trace_event.as_deref() {
        Some(event) => Some(!trace_spec_mentions_event(&spec.trace_spec, event)?),
        None => None,
    };

    let trace_spec_excerpt = match trace_event.as_deref() {
        Some(event) => excerpt_around_match(&spec.trace_spec, |line| {
            line.contains(&format!("IsEvent(\"{event}\")"))
        })?,
        None => None,
    };
    let base_spec_excerpt = match trace_event.as_deref() {
        Some(event) => excerpt_around_match(&spec.base_spec, |line| {
            let trimmed = line.trim_start();
            trimmed.starts_with(event) && trimmed.contains("==")
        })?,
        None => None,
    };

    let event_context = trace_event
        .as_deref()
        .map(event_failure_context)
        .map(|ctx| {
            let cleaned = ctx.trim();
            // The event_failure_context strings end with a space; clean it.
            cleaned.to_owned()
        });

    Ok(DiagnoseReport {
        spec: report.spec,
        status: report.status,
        trace_length: report.trace_length,
        tlc_diameter: report.tlc_diameter,
        failing_entry,
        context: report.context,
        source_file,
        source_line,
        trace_event,
        naming_mismatch,
        trace_spec_excerpt,
        base_spec_excerpt,
        tlc_raw_output: report.tlc_raw_output,
        message: report.message,
        event_context,
    })
}

fn trace_spec_mentions_event(path: &Path, event_name: &str) -> Result<bool, String> {
    let contents = fs::read_to_string(path)
        .map_err(|error| format!("failed to read {}: {error}", path.display()))?;
    Ok(contents.contains(&format!("IsEvent(\"{event_name}\")")))
}

fn excerpt_around_match(
    path: &Path,
    predicate: impl Fn(&str) -> bool,
) -> Result<Option<SpecExcerpt>, String> {
    let contents = fs::read_to_string(path)
        .map_err(|error| format!("failed to read {}: {error}", path.display()))?;
    let lines = contents.lines().collect::<Vec<_>>();
    for (index, line) in lines.iter().enumerate() {
        if !predicate(line) {
            continue;
        }

        let start = index.saturating_sub(DEFAULT_FAILURE_CONTEXT);
        let end = (index + DEFAULT_FAILURE_CONTEXT + 1).min(lines.len());
        return Ok(Some(SpecExcerpt {
            file: path_string(path),
            line: index + 1,
            snippet: lines[start..end].join("\n"),
        }));
    }
    Ok(None)
}

fn parse_only_filter(only: Option<&str>) -> Result<Option<BTreeSet<String>>, String> {
    let Some(only) = only else {
        return Ok(None);
    };

    let parsed = only
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .collect::<BTreeSet<_>>();
    if parsed.is_empty() {
        return Err(String::from("--only must contain at least one spec name"));
    }
    Ok(Some(parsed))
}

fn parse_tlc_diameter(output: &str) -> Option<usize> {
    for line in output.lines().rev() {
        let lower = line.to_ascii_lowercase();
        if (lower.contains("diameter")
            || lower.contains("depth of the complete state graph search"))
            && let Some(value) = extract_last_usize(line)
        {
            return Some(value);
        }
    }
    None
}

fn tlc_accepts_full_trace(trace_length: usize, diameter: Option<usize>) -> bool {
    matches!(diameter, Some(value) if value == trace_length || value == trace_length + 1)
}

fn extract_last_usize(line: &str) -> Option<usize> {
    line.split(|character: char| !character.is_ascii_digit())
        .rfind(|segment| !segment.is_empty())
        .and_then(|segment| segment.parse::<usize>().ok())
}

fn combine_output(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout.into_owned(),
        (true, false) => stderr.into_owned(),
        (false, false) => format!("{stdout}\n{stderr}"),
    }
}

fn resolve_process_path(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }

    std::env::current_dir()
        .map(|current_dir| current_dir.join(path))
        .map_err(|error| format!("failed to resolve current directory: {error}"))
}

/// Explain what the TLA+ model was trying to do when processing a trace event that failed.
/// This gives the user actionable context about why the model might have gotten stuck.
fn event_failure_context(event: &str) -> &'static str {
    match event {
        "CreateFrame" => {
            "The model tried to create a new frame (navigable) with an \
optional parent. The frame id must be new (not yet created), and the \
parent must be an existing frame or NoParent for a top-level traversable. \
This event is the navigation path's graphics-side effect, traced for \
the RenderingOpportunity spec from the browsing context creation paths. "
        }
        "ContentCreateChildNavigable" | "ContentCreateTopLevelNavigable" => {
            "The model tried to create a navigable record for a content-initiated \
creation but no free IDs were available, or the parent navigable does not exist. "
        }
        "UserAgentCreateNavigable" => {
            "The model tried to create a navigable record for a user-agent-initiated \
creation but no free IDs were available. "
        }
        "UserAgentCompleteNavigableCreation" | "ContentCompleteNavigableCreation" => {
            "The model tried to complete a navigable creation whose first step has \
not run, or whose navigable does not exist. "
        }
        "Navigate" => {
            "The model tried to create a new navigation but no free navigation IDs were \
available, or the navigable's user-agent creation has not run. This is unlikely to be the root cause \u{2014} a preceding event probably failed first, leaving the model stuck before reaching this entry. "
        }
        "SetOngoingNavigation" => {
            "The model tried to start a navigation by queueing beforeunload for all \
affected navigables. The navigation start queue must be non-empty with this \
navigation at the head. A missing or out-of-order Navigate event is \
the most common cause. "
        }
        "StepsToFireBeforeUnload" => {
            "The model tried to record a beforeunload outcome for a navigable \
(Approved or Aborted). The navigable's beforeunload status must be set to \
'Queued' for this navigation ID first (by the preceding SetOngoingNavigation). \
A missing SetOngoingNavigation event, or a navigable that was not included in \
the affected set, prevents this step. "
        }
        "CheckIfUnloadingIsCanceled" => {
            "The model tried to finalize or abort a navigation, but not all affected \
navigables have resolved their beforeunload status. Every navigable in the \
affected set must have a StepsToFireBeforeUnload event (outcome \"Approved\" or \
\"Aborted\") before CheckIfUnloadingIsCanceled can proceed. A missing \
StepsToFireBeforeUnload event for one or more affected navigables is the most \
common cause. A navigation that a newer navigation superseded by setting the \
navigable's ongoing navigation is aborted by the model, so a \"finalized\" \
status for a superseded navigation is rejected. "
        }
        "AbandonNavigation" => {
            "The model tried to abandon a navigation whose navigable's ongoing \
navigation changed, but its beforeunload check has not resolved every affected \
navigable yet, or the navigable's ongoing navigation is still this navigation. \
A navigation is abandoned only after its beforeunload check finished, and only \
once a newer navigation has taken over the navigable's ongoing navigation. "
        }
        "ParsingDone" => {
            "The model tried to move a document from parsing to interactive, \
which needs the document to be in phase parsing — its destination-document \
placement event must have been traced first. "
        }
        "DomContentLoaded" => {
            "The model tried to fire DOMContentLoaded while the document was \
still parsing or the event already fired. "
        }
        "NothingDelaysLoad" => {
            "The model tried to end a load event delay for a document that had \
nothing delaying its load event. "
        }
        "DocumentLoad" => {
            "The model tried to complete a document that is not interactive, \
has not fired DOMContentLoaded, or still has a load event delay. "
        }
        "FinalizeCrossDocumentNavigation" => {
            "The model tried to finalize a navigation whose document is not \
complete: the content process reports the commit only after the load event, \
so a missing DocumentLoad event is the most common cause. "
        }
        "NoteUiStateUpdate" => {
            "The model tried to note a UI state update for a frame. When \
a render is in flight or the top-level has no rendering opportunity, \
ui_state_update_count is set to batch the update. Otherwise, when the \
embedder has a rendering opportunity (rendering_opportunity), pending is \
incremented to start a new render; when there is no rendering opportunity, \
ui_state_update_count is set and the embedder is asked to paint (which sends \
RenderingOpportunity). This step may fail if the relevant counter has reached \
MaxCounter. "
        }
        "RenderingOpportunity" => {
            "The model tried to apply a RenderingOpportunity action: the \
embedder can present a frame (sent at each paint, paced by vsync). The \
rendering_opportunity flag is set; when no render is in flight and a batched \
UI state update or animating content exists, a render starts immediately. "
        }
        "UpdateTheRendering" => {
            "The model tried to apply an UpdateTheRendering action. Content has \
rendered the frame, advancing rendering_updated to match pending. This step \
requires rendering_updated < pending (content is behind the request). "
        }
        "GraphicsComputed" => {
            "The model tried to apply a GraphicsComputed action. Graphics finished \
the frame's output. It advances composed to match rendering_updated, which \
requires rendering_updated > composed (content rendered a top-level frame \
not yet output). "
        }
        "Deadline" => {
            "The model tried to apply a Deadline action. The render cycle's \
deadline expired before the top-level frame arrived, so graphics composed \
the committed root. The composition presents no new content state (no \
counter moves); it requires an outstanding top-level update \
(pending > composed), and the late top-level frame composes separately \
when it arrives (GraphicsComputed). "
        }
        "OutOfBandComputed" => {
            "The model tried to apply an OutOfBandComputed action. Graphics \
presented a video frame against the committed root with no content update \
in flight. The action moves no counter, so it requires an idle pipeline \
(pending = composed = rendering_updated). "
        }
        _ => {
            "The model could not apply this event. Check the trace model \
preconditions for this action in the TLA+ spec. "
        }
    }
}

fn failure_message(trace_length: usize, diameter: Option<usize>, tlc_success: bool) -> String {
    match (diameter, tlc_success) {
        (Some(diameter), true) => format!(
            "TLC accepted a prefix of length {}, but the trace has {trace_length} entries",
            diameter.saturating_sub(1)
        ),
        (Some(diameter), false) => format!(
            "TLC exited unsuccessfully after reaching a diameter of {diameter} for a trace of length {trace_length}"
        ),
        (None, true) => {
            format!(
                "TLC did not report a state-graph diameter for a trace of length {trace_length}"
            )
        }
        (None, false) => {
            String::from("TLC exited unsuccessfully and did not report a state-graph diameter")
        }
    }
}

fn print_human_report(results: &[SpecReport]) {
    for result in results {
        match result.status {
            SpecStatus::Skip => {
                println!(
                    "SKIP {} {}",
                    result.spec,
                    result.message.as_deref().unwrap_or("")
                );
            }
            SpecStatus::None => {
                println!(
                    "NONE {} {}",
                    result.spec,
                    result.message.as_deref().unwrap_or("")
                );
            }
            SpecStatus::Ok => {
                println!("CHECK {} ... OK", result.spec);
            }
            SpecStatus::Fail => {
                println!("CHECK {} ... FAIL", result.spec);
                if let Some(message) = result.message.as_deref() {
                    println!("  {message}");
                }
                if let Some(failing_entry) = result.failing_entry.as_ref() {
                    let source_file = failing_entry
                        .get("source_file")
                        .and_then(Value::as_str)
                        .unwrap_or("<unknown>");
                    let source_line = failing_entry
                        .get("source_line")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let event = failing_entry
                        .get("event")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    println!("  failing entry source: {source_file}:{source_line}");
                    println!("    {:?}", event_failure_context(event));
                }
                if let Some(failing_entry) = result.failing_entry.as_ref() {
                    println!("  failing NDJSON entry:");
                    println!(
                        "    {}",
                        serde_json::to_string(failing_entry).unwrap_or_default()
                    );
                }
                if !result.context.is_empty() {
                    println!("  preceding context entries:");
                    for entry in &result.context {
                        println!("    {}", serde_json::to_string(entry).unwrap_or_default());
                    }
                }
                if let Some(tlc_output) = result.tlc_raw_output.as_ref() {
                    println!("  TLC output (counterexample trace):");
                    for line in tlc_output.lines() {
                        println!("    | {line}");
                    }
                }
            }
        }
    }
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn with_validation_workspace<T>(
    workspace_root: Option<PathBuf>,
    action: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    let workspace_root = workspace_root.unwrap_or_else(default_validation_workspace_root);
    recreate_dir(&workspace_root)?;
    let result = action(&workspace_root);
    let cleanup_result = remove_dir_all_if_exists(&workspace_root);
    match (result, cleanup_result) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(cleanup_error)) => Err(cleanup_error),
        (Err(error), Err(cleanup_error)) => Err(format!("{error}; {cleanup_error}")),
    }
}

fn default_validation_workspace_root() -> PathBuf {
    let base_stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "formal-web-validation-{}-{}",
        std::process::id(),
        base_stamp
    ))
}

fn recreate_dir(path: &Path) -> Result<(), String> {
    remove_dir_all_if_exists(path)?;
    fs::create_dir_all(path)
        .map_err(|error| format!("failed to create directory {}: {error}", path.display()))
}

fn remove_dir_all_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "failed to remove directory {}: {error}",
            path.display()
        )),
    }
}
