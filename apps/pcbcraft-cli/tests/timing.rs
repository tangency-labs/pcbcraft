//! End-to-end CLI tests for opt-in `PCBCRAFT_MCP_TIMING` recording and `pcbcraft-cli timing-summary`.
#![allow(clippy::unwrap_used)]

use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

use serde_json::{Value, json};

/// Read a timing file's JSON Lines and check that every record carries `record_version` 1, one
/// run id and a UTC RFC 3339 start time, with start times never going backwards; return the run id.
fn record_run_id(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap();
    let records: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert!(!records.is_empty());
    let shape = "dddd-dd-ddTdd:dd:dd.ddddddZ";
    for record in &records {
        assert_eq!(record["record_version"], json!(1), "{record}");
        assert!(record["run_id"].as_str().is_some_and(|run| !run.is_empty()), "{record}");
        assert_eq!(record["run_id"], records[0]["run_id"], "one run id per process");
        let started_at = record["started_at"].as_str().unwrap();
        assert!(
            started_at.len() == shape.len()
                && started_at.bytes().zip(shape.bytes()).all(|(byte, want)| if want == b'd' { byte.is_ascii_digit() } else { byte == want }),
            "{record}"
        );
    }
    for pair in records.windows(2) {
        assert!(pair[0]["started_at"].as_str() <= pair[1]["started_at"].as_str(), "start times went backwards: {} then {}", pair[0], pair[1]);
    }
    records[0]["run_id"].as_str().unwrap().to_owned()
}

/// Run `pcbcraft-cli mcp --project <project>` with `stdin` and an optional `PCBCRAFT_MCP_TIMING`
/// destination, returning raw stdout bytes.
fn run_mcp(project: &Path, stdin: &str, timing_path: Option<&Path>) -> Vec<u8> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"));
    command.args(["mcp", "--read-only", "--project"]).arg(project).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    match timing_path {
        Some(path) => {
            command.env(pcbcraft_mcp::TIMING_ENV, path);
        }
        None => {
            command.env_remove(pcbcraft_mcp::TIMING_ENV);
        }
    }
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "mcp failed: {}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stderr.is_empty(), "unexpected stderr: {}", String::from_utf8_lossy(&output.stderr));
    output.stdout
}

/// `PCBCRAFT_MCP_TIMING` writes one JSONL record per call without changing MCP stdout, nothing
/// is written when unset, and `pcbcraft-cli timing-summary` prints the per-run summary.
#[test]
fn cli_mcp_timing_env_and_timing_summary_subcommand() {
    let dir = tempfile::tempdir().unwrap();
    let timing_file = dir.path().join("run.jsonl");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/app/tests/fixtures/split/two-resistors/project.json");

    let mut transcript = String::new();
    for line in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"cli-test","version":"1"}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_commands","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"inspect_project","arguments":{}}}),
    ] {
        transcript.push_str(&line.to_string());
        transcript.push('\n');
    }

    let untimed_stdout = run_mcp(&fixture, &transcript, None);
    assert!(!timing_file.exists(), "timing file must not exist when PCBCRAFT_MCP_TIMING is unset");

    let timed_stdout = run_mcp(&fixture, &transcript, Some(&timing_file));
    assert_eq!(timed_stdout, untimed_stdout, "PCBCRAFT_MCP_TIMING must not alter MCP stdout");
    assert!(timing_file.is_file(), "timing file must be created when PCBCRAFT_MCP_TIMING is set");
    let run_id = record_run_id(&timing_file);
    // Another process is another run.
    let second_file = dir.path().join("second.jsonl");
    assert_eq!(run_mcp(&fixture, &transcript, Some(&second_file)), untimed_stdout);
    assert_ne!(record_run_id(&second_file), run_id, "each process has its own run id");

    let summary_out = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).args(["timing-summary"]).arg(&timing_file).output().unwrap();
    assert!(summary_out.status.success(), "timing-summary failed: {}", String::from_utf8_lossy(&summary_out.stderr));
    let summary_text = String::from_utf8(summary_out.stdout).unwrap();
    assert!(summary_text.contains("Calls: 3 (errors: 0)"), "{summary_text}");
    assert!(summary_text.contains("transport"), "{summary_text}");
    assert!(summary_text.contains("dispatch"), "{summary_text}");
    assert!(summary_text.contains("command_execution"), "{summary_text}");
    assert!(summary_text.contains("response_preparation"), "{summary_text}");
    assert!(summary_text.contains("inspect_project"), "{summary_text}");
    assert!(summary_text.contains("list_commands"), "{summary_text}");
    // No call's measured phases exceeded its total, so nothing was scaled to fit.
    assert!(!summary_text.contains("Clamped"), "{summary_text}");
}
