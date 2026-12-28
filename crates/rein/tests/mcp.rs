//! Drives `rein serve --mcp` over stdio, as Claude Code or Codex would, through support-ticket and pr-handling.

mod common;

use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use common::Client;
use serde_json::json;

/// A scratch folder for saved runs, emptied first, so runs from an earlier test do not show up here.
fn saved_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rein-mcp-saved-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Starts `rein serve --mcp` in the examples folder, with saved runs in `saved`, and initializes the client.
fn serve(saved: &Path) -> (Child, Client) {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .canonicalize()
        .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_rein"))
        .env("REIN_RUNS_DIR", "")
        .env("REIN_SAVED_RUNS_DIR", saved)
        .args(["serve", "--mcp"])
        .current_dir(&examples)
        .env("REIN_HOME", examples.join("no-user-programs"))
        .env("REIN_SYSTEM_DIRS", "")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut client = Client {
        stdin: child.stdin.take().unwrap(),
        stdout: BufReader::new(child.stdout.take().unwrap()),
        id: 0,
    };
    let init = client.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "rein", "{init}");
    client.notify("notifications/initialized");
    (child, client)
}

#[test]
fn mcp_host_walks_support_ticket_to_done_and_keeps_the_run_on_a_bad_answer() {
    let saved = saved_dir("ticket");
    let (mut child, mut client) = serve(&saved);

    let programs = client.call("rein_programs", json!({}));
    let ticket = programs
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "support-ticket")
        .unwrap();
    assert_eq!(ticket["first_step"]["key"], "main.vip");

    let first = client.call("rein_start", json!({"name": "support-ticket"}));
    assert_eq!(first["kind"], "question");
    assert!(first.get("answers").is_none() && first.get("trace").is_none(), "{first}");
    let run = first["run"].as_str().unwrap().to_string();

    let bad = client.call("rein_answer", json!({"run_id": run, "value": "maybe"}));
    assert_eq!(bad["kind"], "error");
    let status = client.call("rein_status", json!({"run_id": run}));
    assert_eq!(
        status["key"], "main.vip",
        "a bad answer keeps the run waiting on the same key"
    );
    assert!(status.get("answers").is_none() && status.get("trace").is_none(), "{status}");

    for value in ["no", "how_to", "yes"] {
        let last = client.call("rein_answer", json!({"run_id": run, "value": value}));
        assert!(last.get("answers").is_none() && last.get("trace").is_none(), "{last}");
    }
    let last = client.call("rein_answer", json!({"run_id": run, "value": "yes", "verbose": true}));
    assert!(last["answers"].is_object(), "{last}");
    assert_eq!(last["kind"], "done", "{last}");
    assert_eq!(last["instruction"], "Tell the customer: Glad the help article solved the problem. Reply to this ticket if it comes back. Then close the ticket as\nsolved.");
    assert_eq!(last["trace"], json!(["main", "faq"]));

    let stopped = client.call("rein_stop", json!({"run_id": run}));
    assert_eq!(stopped["stopped"], true);
    drop(client);
    child.wait().unwrap();
}

#[test]
fn a_saved_run_keeps_its_inputs_across_a_server_restart() {
    let saved = saved_dir("restart");
    let pr = "https://github.com/o/r/pull/1";

    let (mut first_server, mut client) = serve(&saved);
    let start = client.call("rein_start", json!({"name": "pr-handling", "inputs": {"pr": pr}}));
    assert_eq!(start["key"], "main.draft", "{start}");
    let run = start["run"].as_str().unwrap().to_string();
    let answered = client.call("rein_answer", json!({"run_id": run, "value": "no"}));
    assert_eq!(answered["key"], "main.task", "{answered}");
    drop(client);
    first_server.wait().unwrap();

    // A new server knows nothing of the first. The run still answers, with no inputs sent again.
    let (mut second_server, mut client) = serve(&saved);
    let listed = client.call("rein_list", json!({}));
    assert_eq!(listed[0]["run"], run.as_str(), "{listed}");
    assert_eq!(listed[0]["program"], "pr-handling", "{listed}");

    let status = client.call("rein_status", json!({"run_id": run}));
    assert_eq!(status["key"], "main.task", "{status}");
    let next = client.call("rein_answer", json!({"run_id": run, "value": "review", "verbose": true}));
    assert_eq!(next["key"], "review.own_pr", "{next}");
    assert_eq!(next["trace"], json!(["main", "review"]), "{next}");

    client.call("rein_stop", json!({"run_id": run}));
    drop(client);
    second_server.wait().unwrap();
}

#[test]
fn rein_list_takes_a_limit_and_shows_both_runs_without_one() {
    let saved = saved_dir("list-limit");
    let (mut server, mut client) = serve(&saved);
    let pr = "https://github.com/o/r/pull/1";
    let older = client.call("rein_start", json!({"name": "pr-handling", "inputs": {"pr": pr}}));
    let newer = client.call("rein_start", json!({"name": "pr-handling", "inputs": {"pr": pr}}));

    let one = client.call("rein_list", json!({"limit": 1}));
    assert_eq!(one.as_array().unwrap().len(), 1, "{one}");
    assert_eq!(one[0]["run"], newer["run"], "{one}");

    let both = client.call("rein_list", json!({}));
    assert_eq!(both.as_array().unwrap().len(), 2, "{both}");
    assert_eq!(both[1]["run"], older["run"], "{both}");

    // A call with no `arguments` field at all still lists the default number of runs.
    let reply = client.request("tools/call", json!({"name": "rein_list"}));
    assert_ne!(reply["result"]["isError"], true, "{reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let bare: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(bare.as_array().unwrap().len(), 2, "{bare}");
    let items = reply["result"]["content"].as_array().unwrap();
    assert!(items.iter().all(|item| !item["text"].as_str().unwrap_or_default().contains("not shown")), "{reply}");

    // A limit that leaves a run out adds a notice as a second text item.
    let reply = client.request("tools/call", json!({"name": "rein_list", "arguments": {"limit": 1}}));
    let items = reply["result"]["content"].as_array().unwrap();
    assert!(items.iter().any(|item| item["text"].as_str().unwrap_or_default().contains("1 older saved run is not shown")), "{reply}");

    // A negative limit is an error that names the rule, not the Rust type.
    let reply = client.request("tools/call", json!({"name": "rein_list", "arguments": {"limit": -1}}));
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("limit must be a whole number, 0 or more"), "{reply}");
    assert!(!text.contains("usize"), "{reply}");

    client.call("rein_stop", json!({"run_id": older["run"]}));
    client.call("rein_stop", json!({"run_id": newer["run"]}));
    drop(client);
    server.wait().unwrap();
}

#[test]
fn rein_list_on_a_saved_runs_folder_that_is_a_file_is_an_mcp_error() {
    let saved = saved_dir("store-file");
    std::fs::write(&saved, "not a folder").unwrap();
    let (mut server, mut client) = serve(&saved);
    let reply = client.request("tools/call", json!({"name": "rein_list", "arguments": {}}));
    std::fs::remove_file(&saved).unwrap();
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("cannot read the saved runs in"), "{reply}");
    drop(client);
    server.wait().unwrap();
}

#[test]
fn rein_answer_on_an_unknown_run_is_an_mcp_error() {
    let saved = saved_dir("unknown");
    let (mut server, mut client) = serve(&saved);
    let reply = client.request("tools/call", json!({"name": "rein_answer", "arguments": {"run_id": "run-nope", "value": "x"}}));
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("unknown run"), "{reply}");
    drop(client);
    server.wait().unwrap();
}

/// A folder with one program file, `main.rein`, whose entry takes two `string` inputs, each with a description.
fn two_text_inputs_program() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rein-mcp-program-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("main.rein"),
        "interface Input {\n  /** The task to do. */\n  task: string;\n  /** Notes for the agent. */\n  notes: string;\n  /** Draft? */\n  draft: boolean;\n}\n\n/** Entry. */\n@timeout(0)\nexport default function main({ task, notes, draft }: Input) {\n  if (draft) {\n    return `Stop ${task}.`;\n  }\n  return `Go ${notes}.`;\n}\n",
    )
    .unwrap();
    dir
}

#[test]
fn rein_start_names_every_missing_input_in_one_error() {
    let saved = saved_dir("missing-inputs");
    let program = two_text_inputs_program().join("main.rein");
    let (mut server, mut client) = serve(&saved);
    let reply = client.request("tools/call", json!({"name": "rein_start", "arguments": {"name": program.to_str().unwrap()}}));
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let error: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(error["kind"], "error", "{error}");
    assert_eq!(
        error["message"],
        "missing inputs `task` (The task to do.), `notes` (Notes for the agent.); give them with --input task=<value> --input notes=<value> (CLI), or as \"inputs\": {\"task\": \"<value>\", \"notes\": \"<value>\"} (MCP, --stdin)",
        "{error}"
    );
    drop(client);
    server.wait().unwrap();
}

#[test]
fn rein_start_names_the_missing_input_with_its_description() {
    let saved = saved_dir("missing-input");
    let (mut server, mut client) = serve(&saved);
    let reply = client.request("tools/call", json!({"name": "rein_start", "arguments": {"name": "pr-handling"}}));
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let error: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        error["message"],
        "missing input `pr` (The link of the pull request to handle.); give it with --input pr=<value> (CLI), or as \"inputs\": {\"pr\": \"<value>\"} (MCP, --stdin)",
        "{error}"
    );
    drop(client);
    server.wait().unwrap();
}
