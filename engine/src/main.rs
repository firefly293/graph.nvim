//! CLI entrypoint and interactive event loop for `graph-engine`.
//!
//! Parses command-line arguments, loads and merges graph JSON input and
//! optional configuration overlays, initializes the terminal guard, drives the
//! simulation/render loop, and emits NDJSON [`EngineEvent`] records.

use std::fs::{self, File, OpenOptions};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use crossterm::event;
use graph_engine::commands::{CommandReceiver, spawn_command_reader};
use graph_engine::render::render;
use graph_engine::terminal::TerminalGuard;
use graph_engine::{App, GraphInput, demo_graph, merge_json};
use serde_json::{Map, Value};

/// Package version pulled from `Cargo.toml`.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// CLI help text displayed for `-h` / `--help`.
const HELP_TEXT: &str = "\
graph-engine - force-directed graph physics and Braille terminal renderer

USAGE:
    graph-engine [OPTIONS]

OPTIONS:
    -i, --input <PATH>       Read GraphInput JSON from PATH ('-' for stdin)
    -c, --config <PATH>      Merge GraphConfig JSON overrides over input.config
    -o, --output <PATH>      Append NDJSON EngineEvent lines to PATH
        --commands <PATH>    Tail live NDJSON EngineCommand lines from PATH
        --demo               Launch with the built-in multi-cluster demo graph
        --keep-open          Do not exit when activating a node
        --stdout             Print collected NDJSON events to stdout on exit
    -h, --help               Print help information
    -V, --version            Print version information
";

/// Parsed command-line options for `graph-engine`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct CliOptions {
    /// Input JSON file path, or `"-"` to read from stdin.
    input: Option<PathBuf>,
    /// Optional `GraphConfig` JSON overlay path.
    config: Option<PathBuf>,
    /// Optional NDJSON event output file path.
    output: Option<PathBuf>,
    /// Optional NDJSON inbound live command file or FIFO path.
    commands: Option<PathBuf>,
    /// Whether to run with the built-in demo graph.
    demo: bool,
    /// Whether to keep running after a node activation event.
    keep_open: bool,
    /// Whether to print collected NDJSON events to stdout after exit.
    stdout: bool,
    /// Whether `-h` / `--help` was requested.
    help: bool,
    /// Whether `-V` / `--version` was requested.
    version: bool,
}

/// Parses CLI arguments from an iterator (excluding the program name).
fn parse_args<I>(args: I) -> Result<CliOptions, String>
where
    I: IntoIterator<Item = String>,
{
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter();

    while let Some(arg) = iter.next() {
        if let Some(val) = arg.strip_prefix("--input=") {
            opts.input = Some(PathBuf::from(val));
        } else if let Some(val) = arg.strip_prefix("--config=") {
            opts.config = Some(PathBuf::from(val));
        } else if let Some(val) = arg.strip_prefix("--output=") {
            opts.output = Some(PathBuf::from(val));
        } else if let Some(val) = arg.strip_prefix("--commands=") {
            opts.commands = Some(PathBuf::from(val));
        } else {
            match arg.as_str() {
                "-i" | "--input" => {
                    let val = iter
                        .next()
                        .ok_or_else(|| format!("missing value for {arg}"))?;
                    opts.input = Some(PathBuf::from(val));
                }
                "-c" | "--config" => {
                    let val = iter
                        .next()
                        .ok_or_else(|| format!("missing value for {arg}"))?;
                    opts.config = Some(PathBuf::from(val));
                }
                "-o" | "--output" => {
                    let val = iter
                        .next()
                        .ok_or_else(|| format!("missing value for {arg}"))?;
                    opts.output = Some(PathBuf::from(val));
                }
                "--commands" => {
                    let val = iter
                        .next()
                        .ok_or_else(|| format!("missing value for {arg}"))?;
                    opts.commands = Some(PathBuf::from(val));
                }
                "--demo" => opts.demo = true,
                "--keep-open" => opts.keep_open = true,
                "--stdout" => opts.stdout = true,
                "-h" | "--help" => opts.help = true,
                "-V" | "--version" => opts.version = true,
                _ => return Err(format!("unknown argument: {arg}")),
            }
        }
    }

    if opts.demo && opts.input.is_some() {
        return Err("cannot combine --demo with --input".to_string());
    }

    Ok(opts)
}

/// Deep-merges a JSON config `overlay` object onto `input.config`.
fn apply_config_overlay(
    input: GraphInput,
    overlay: Value,
) -> Result<GraphInput, String> {
    if !overlay.is_object() {
        return Err("config overlay must be a JSON object".to_string());
    }
    let mut root = serde_json::to_value(input)
        .map_err(|e| format!("failed to serialize graph input: {e}"))?;
    let obj = root
        .as_object_mut()
        .ok_or_else(|| "graph input did not serialize to object".to_string())?;
    let config_slot = obj
        .entry("config")
        .or_insert_with(|| Value::Object(Map::new()));
    if !config_slot.is_object() {
        *config_slot = Value::Object(Map::new());
    }
    merge_json(config_slot, overlay);
    serde_json::from_value(root)
        .map_err(|e| format!("failed to deserialize merged config: {e}"))
}

/// Reads all bytes from standard input as a UTF-8 string.
fn read_stdin_string() -> Result<String, String> {
    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| format!("failed to read stdin: {e}"))?;
    Ok(buf)
}

/// Loads [`GraphInput`] from `--demo`, `--input`, or piped stdin, then applies
/// any `--config` JSON overlay via [`merge_json`].
fn load_input(
    input_path: Option<&Path>,
    config_path: Option<&Path>,
    demo: bool,
) -> Result<GraphInput, String> {
    let input = if demo {
        demo_graph()
    } else if let Some(path) = input_path {
        let raw = if path == Path::new("-") {
            read_stdin_string()?
        } else {
            fs::read_to_string(path).map_err(|e| {
                format!("failed to read input '{}': {e}", path.display())
            })?
        };
        serde_json::from_str::<GraphInput>(&raw)
            .map_err(|e| format!("invalid graph input JSON: {e}"))?
    } else if !io::stdin().is_terminal() {
        let raw = read_stdin_string()?;
        serde_json::from_str::<GraphInput>(&raw)
            .map_err(|e| format!("invalid graph input JSON on stdin: {e}"))?
    } else {
        demo_graph()
    };

    if let Some(cfg_path) = config_path {
        let cfg_raw = fs::read_to_string(cfg_path).map_err(|e| {
            format!("failed to read config '{}': {e}", cfg_path.display())
        })?;
        let overlay: Value = serde_json::from_str(&cfg_raw)
            .map_err(|e| format!("invalid config JSON: {e}"))?;
        apply_config_overlay(input, overlay)
    } else {
        Ok(input)
    }
}

/// Runs the interactive draw, event-drain, physics-tick, and event-flush loop.
fn run_loop(
    guard: &mut TerminalGuard,
    app: &mut App,
    cmd_rx: Option<&CommandReceiver>,
    mut output_file: Option<&mut File>,
    collect_stdout: bool,
) -> Result<Vec<String>, String> {
    let mut stdout_lines = Vec::new();

    loop {
        if let Some(rx) = cmd_rx {
            for cmd in rx.try_drain() {
                app.apply_command(cmd);
            }
        }
        if app.should_quit {
            break;
        }

        if app.take_redraw() {
            guard
                .terminal_mut()
                .draw(|frame| {
                    let area = frame.area();
                    render(app, area, frame.buffer_mut());
                })
                .map_err(|e| format!("failed to draw terminal frame: {e}"))?;
        }

        let timeout = app.frame_interval();
        if event::poll(timeout)
            .map_err(|e| format!("failed to poll terminal event: {e}"))?
        {
            let ev = event::read()
                .map_err(|e| format!("failed to read terminal event: {e}"))?;
            app.handle_event(ev);

            while event::poll(Duration::ZERO)
                .map_err(|e| format!("failed to drain terminal events: {e}"))?
            {
                let queued = event::read().map_err(|e| {
                    format!("failed to read queued terminal event: {e}")
                })?;
                app.handle_event(queued);
            }
        }

        if let Some(rx) = cmd_rx {
            for cmd in rx.try_drain() {
                app.apply_command(cmd);
            }
        }

        app.tick();

        for ev in app.take_events() {
            let line = serde_json::to_string(&ev)
                .map_err(|e| format!("failed to serialize event: {e}"))?;
            if let Some(file) = output_file.as_deref_mut() {
                writeln!(file, "{line}")
                    .map_err(|e| format!("failed to write event: {e}"))?;
                file.flush()
                    .map_err(|e| format!("failed to flush output: {e}"))?;
            }
            if collect_stdout {
                stdout_lines.push(line);
            }
        }

        if app.should_quit {
            break;
        }
    }

    Ok(stdout_lines)
}

/// Executes the CLI workflow and returns any error message for reporting.
fn run() -> Result<(), String> {
    let opts = parse_args(std::env::args().skip(1))?;
    if opts.help {
        print!("{HELP_TEXT}");
        return Ok(());
    }
    if opts.version {
        println!("graph-engine {VERSION}");
        return Ok(());
    }

    let input =
        load_input(opts.input.as_deref(), opts.config.as_deref(), opts.demo)?;
    let mut app = App::new(input, opts.keep_open);

    let cmd_rx = match opts.commands {
        Some(path) => {
            let poll = Duration::from_millis(app.ui.command_poll_ms.max(5));
            let rx = spawn_command_reader(path, poll)
                .map_err(|e| format!("failed to start command reader: {e}"))?;
            app.live_connected = true;
            Some(rx)
        }
        None => None,
    };

    let mut output_file = match opts.output.as_ref() {
        Some(path) => {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "failed to create output directory '{}': {e}",
                        parent.display(),
                    )
                })?;
            }
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|e| {
                    format!("failed to open output '{}': {e}", path.display())
                })?;
            Some(file)
        }
        None => None,
    };

    let stdout_lines = {
        let mut guard = TerminalGuard::init()
            .map_err(|e| format!("failed to initialize terminal: {e}"))?;
        run_loop(
            &mut guard,
            &mut app,
            cmd_rx.as_ref(),
            output_file.as_mut(),
            opts.stdout,
        )?
    };

    if opts.stdout && !stdout_lines.is_empty() {
        let mut stdout = io::stdout().lock();
        for line in stdout_lines {
            writeln!(stdout, "{line}")
                .map_err(|e| format!("failed to write stdout events: {e}"))?;
        }
        stdout
            .flush()
            .map_err(|e| format!("failed to flush stdout: {e}"))?;
    }

    Ok(())
}

/// Binary entry point delegating to [`run`] and mapping errors to exit code 1.
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("graph-engine: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
/// Unit tests for CLI parsing and deep config merging.
mod tests {
    use super::*;
    use serde_json::json;

    /// Converts string slices into `Vec<String>` for [`parse_args`] tests.
    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parses_all_cli_flags() {
        let opts = parse_args(args(&[
            "-i",
            "graph.json",
            "-c",
            "cfg.json",
            "-o",
            "events.ndjson",
            "--keep-open",
            "--stdout",
        ]))
        .expect("valid flags");

        assert_eq!(opts.input, Some(PathBuf::from("graph.json")));
        assert_eq!(opts.config, Some(PathBuf::from("cfg.json")));
        assert_eq!(opts.output, Some(PathBuf::from("events.ndjson")));
        assert!(!opts.demo);
        assert!(opts.keep_open);
        assert!(opts.stdout);
        assert!(!opts.help);
        assert!(!opts.version);
    }

    #[test]
    fn parses_equals_syntax_and_demo_flags() {
        let opts = parse_args(args(&[
            "--demo",
            "--config=override.json",
            "--output=out.ndjson",
            "--commands=cmds.ndjson",
        ]))
        .expect("valid demo flags");

        assert!(opts.demo);
        assert_eq!(opts.config, Some(PathBuf::from("override.json")));
        assert_eq!(opts.output, Some(PathBuf::from("out.ndjson")));
        assert_eq!(opts.commands, Some(PathBuf::from("cmds.ndjson")));
    }

    #[test]
    fn rejects_conflicting_demo_and_input() {
        let err = parse_args(args(&["--demo", "--input", "foo.json"]))
            .expect_err("conflict must fail");
        assert!(err.contains("cannot combine"));
    }

    #[test]
    fn rejects_unknown_argument_and_missing_value() {
        assert!(parse_args(args(&["--bogus"])).is_err());
        assert!(parse_args(args(&["-i"])).is_err());
        assert!(parse_args(args(&["--config"])).is_err());
        assert!(parse_args(args(&["--output"])).is_err());
        assert!(parse_args(args(&["--commands"])).is_err());
    }

    #[test]
    fn config_overlay_deep_merges_preserving_unmodified_fields() {
        let mut base = demo_graph();
        base.config.physics.link_length = 14.0;
        base.config.ui.title = "base-title".to_string();
        base.config.theme.bg = Some("#101010".to_string());
        base.config
            .theme
            .group_colors
            .insert("rs".to_string(), "#ff9e64".to_string());

        let overlay = json!({
            "physics": {
                "repulsion": 220.0
            },
            "ui": {
                "show_footer": false
            },
            "theme": {
                "accent": "#7aa2f7",
                "group_colors": {
                    "lua": "#bb9af7"
                }
            }
        });

        let merged = apply_config_overlay(base, overlay)
            .expect("config overlay merges cleanly");

        // Overridden values take effect.
        assert_eq!(merged.config.physics.repulsion, 220.0);
        assert!(!merged.config.ui.show_footer);
        assert_eq!(merged.config.theme.accent.as_deref(), Some("#7aa2f7"));
        assert_eq!(
            merged
                .config
                .theme
                .group_colors
                .get("lua")
                .map(String::as_str),
            Some("#bb9af7"),
        );

        // Unmodified sibling values from input.config are preserved.
        assert_eq!(merged.config.physics.link_length, 14.0);
        assert_eq!(merged.config.ui.title, "base-title");
        assert_eq!(merged.config.theme.bg.as_deref(), Some("#101010"));
        assert_eq!(
            merged
                .config
                .theme
                .group_colors
                .get("rs")
                .map(String::as_str),
            Some("#ff9e64"),
        );
    }

    #[test]
    fn load_input_reads_files_and_merges_config() {
        let dir = std::env::temp_dir()
            .join(format!("graph_engine_main_test_{}", std::process::id(),));
        fs::create_dir_all(&dir).expect("create temp dir");
        let input_path = dir.join("input.json");
        let config_path = dir.join("config.json");

        let mut base = demo_graph();
        base.config.ui.title = "from-input".to_string();
        fs::write(
            &input_path,
            serde_json::to_string(&base).expect("serialize base"),
        )
        .expect("write input");
        fs::write(
            &config_path,
            r#"{"ui": {"show_hints": false}, "physics": {"seed": 7}}"#,
        )
        .expect("write config");

        let loaded = load_input(Some(&input_path), Some(&config_path), false)
            .expect("load_input succeeds");

        assert_eq!(loaded.config.ui.title, "from-input");
        assert!(!loaded.config.ui.show_hints);
        assert_eq!(loaded.config.physics.seed, Some(7));

        let _ = fs::remove_dir_all(&dir);
    }
}
