//! `rein serve --mcp`: the MCP host. A run is saved to a file, so an agent can start a program and answer it across
//! many tool calls, and the run survives a restart of this server.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{tool, tool_handler, tool_router, ServerHandler, ServiceExt};
use rein_core::step::StepResponse;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::programs;
use crate::run_log::Log;
use crate::saved_run;
use crate::saved_run_error::SavedRunError;
use crate::stale_binary;

const STALE_NOTICE: &str = "rein was upgraded on disk; reconnect the MCP server (/mcp) to use the new version";

#[derive(Clone)]
struct Host {
    log: Arc<Mutex<Log>>,
    binary: Option<Arc<stale_binary::Watch>>,
}

#[derive(Deserialize, JsonSchema)]
struct Name {
    /// The program name, as rein_programs lists it.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
struct Start {
    /// The program name, as rein_programs lists it.
    name: String,
    /// Values of the program's string, format, schema and string-literal union inputs, by name. Give them once here. The run keeps them.
    #[serde(default)]
    inputs: BTreeMap<String, String>,
    /// Return the saved answers and the trace as well. Off by default, because they grow each step.
    #[serde(default)]
    verbose: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ListLimit {
    /// How many of the most recently started runs to show.
    #[serde(default, deserialize_with = "whole_limit")]
    limit: Option<usize>,
}

/// Reads `limit`: null is no limit, a whole number is the limit, and any other value is an error.
fn whole_limit<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<usize>, D::Error> {
    match Option::<Value>::deserialize(de)? {
        None | Some(Value::Null) => Ok(None),
        Some(value) => whole_value(&value).map(Some).map_err(|e| serde::de::Error::custom(format!("limit {e}"))),
    }
}

/// The limit a JSON value holds: a whole number, 0 or more. A whole number above the largest usize is `LimitTooBig`.
fn whole_value(value: &Value) -> Result<usize, SavedRunError> {
    match value.as_u64() {
        Some(n) => usize::try_from(n).map_err(|_| SavedRunError::LimitTooBig),
        // serde_json reads an integer above u64 as a float.
        None if value.as_f64().is_some_and(|f| f.fract() == 0.0 && f >= u64::MAX as f64) => Err(SavedRunError::LimitTooBig),
        None => Err(SavedRunError::LimitNotWhole),
    }
}

#[derive(Deserialize, JsonSchema)]
struct RunId {
    /// The run id that rein_start returned.
    run_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct Answer {
    /// The run id that rein_start returned.
    run_id: String,
    /// The answer to the key the run waits on: yes, no, or one of the options.
    value: String,
    /// Return the saved answers and the trace as well. Off by default, because they grow each step.
    #[serde(default)]
    verbose: bool,
}

#[derive(Deserialize, JsonSchema)]
struct Status {
    /// The run id that rein_start returned.
    run_id: String,
    /// Return the saved answers and the trace as well. Off by default, because they grow each step.
    #[serde(default)]
    verbose: bool,
}

impl Host {
    fn new() -> Host {
        let mut log = Log::process("mcp");
        log.announce();
        Host { log: Arc::new(Mutex::new(log)), binary: stale_binary::Watch::new().map(Arc::new) }
    }

    fn log(&self) -> MutexGuard<'_, Log> {
        self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Wraps a tool outcome, adding the stale-binary notice as a second content item when the binary was replaced.
    fn reply(&self, out: Result<String, String>) -> CallToolResult {
        with_notice(out, self.binary.as_ref().is_some_and(|b| b.replaced()))
    }
}

/// The result text is never changed, so JSON and plain text stay as they are; the notice is a separate text item.
fn with_notice(out: Result<String, String>, stale: bool) -> CallToolResult {
    let (text, is_err) = match out {
        Ok(t) => (t, false),
        Err(t) => (t, true),
    };
    let mut content = vec![ContentBlock::text(text)];
    if stale {
        content.push(ContentBlock::text(format!("notice: {STALE_NOTICE}")));
    }
    if is_err { CallToolResult::error(content) } else { CallToolResult::success(content) }
}

#[tool_router]
impl Host {
    #[tool(description = "List the Rein programs: name, description, and first_step, the step a new run starts on. Pick a program by what it does.")]
    fn rein_programs(&self) -> CallToolResult {
        self.reply(Ok(Value::Array(programs::catalog()).to_string()))
    }

    #[tool(description = "Return the source of a Rein program: its manifest and every .rein file.")]
    fn rein_show(&self, Parameters(Name { name }): Parameters<Name>) -> CallToolResult {
        self.reply(programs::source(&name))
    }

    #[tool(description = "Start a Rein program as a saved run. Pass its inputs once here: the run keeps them, so later calls send only answers. Returns `run` (the run id) and the first step. Answer each question or request with rein_answer until kind is done, then do the done instruction.")]
    fn rein_start(&self, Parameters(Start { name, inputs, verbose }): Parameters<Start>) -> CallToolResult {
        let (run, entry, first) = saved_run::start(&name, inputs, None);
        self.log().start(run.as_deref(), Some(&name), &entry, &first);
        if matches!(first, StepResponse::Error { .. }) {
            return self.reply(Err(saved_run::value(None, &first, verbose).to_string()));
        }
        self.reply(Ok(saved_run::value(run.as_deref(), &first, verbose).to_string()))
    }

    #[tool(description = "Answer the key the run waits on. For a request, do the instruction first. Returns the next step. A wrong value returns an error step; the run stays alive and waits on the same key. A timeout error ends the run. The run keeps its inputs and earlier answers, so send only the new answer.")]
    fn rein_answer(&self, Parameters(Answer { run_id, value, verbose }): Parameters<Answer>) -> CallToolResult {
        let (key, next) = saved_run::answer_asked(&run_id, value.clone());
        if key.is_empty() && matches!(next, StepResponse::Error { .. }) && !next.is_timeout() {
            return self.reply(Err(saved_run::value(Some(&run_id), &next, verbose).to_string()));
        }
        self.log().answer(&run_id, &key, &value, &next);
        self.reply(Ok(saved_run::value(Some(&run_id), &next, verbose).to_string()))
    }

    #[tool(description = "Return the step a run waits on, computed from its saved inputs and answers.")]
    fn rein_status(&self, Parameters(Status { run_id, verbose }): Parameters<Status>) -> CallToolResult {
        let step = saved_run::status(&run_id);
        if matches!(step, StepResponse::Error { .. }) && !step.is_timeout() {
            return self.reply(Err(saved_run::value(Some(&run_id), &step, verbose).to_string()));
        }
        self.reply(Ok(saved_run::value(Some(&run_id), &step, verbose).to_string()))
    }

    #[tool(description = "Stop a run and delete its saved file.")]
    fn rein_stop(&self, Parameters(RunId { run_id }): Parameters<RunId>) -> CallToolResult {
        if let Err(e) = saved_run::stop(&run_id) {
            return self.reply(Err(e));
        }
        self.log().stop(&run_id);
        self.reply(Ok(json!({"run": run_id, "stopped": true}).to_string()))
    }

    #[tool(description = "List the saved runs, each with the step it waits on and its program. Only the most recently started runs are shown, newest first; the default is 20. A higher limit shows more. A run that does not open is shown as an error.")]
    fn rein_list(&self, Parameters(ListLimit { limit }): Parameters<ListLimit>) -> CallToolResult {
        match saved_run::list(limit.unwrap_or(saved_run::DEFAULT_LIMIT)) {
            Ok((runs, notice)) => {
                let mut reply = self.reply(Ok(Value::Array(runs).to_string()));
                if let Some(notice) = notice {
                    reply.content.push(ContentBlock::text(format!("notice: {notice}")));
                }
                reply
            }
            Err(e) => self.reply(Err(e.to_string())),
        }
    }
}

#[tool_handler(
    name = "rein",
    version = "0.1.0",
    instructions = "Rein programs are step-by-step processes. Find one with rein_programs, start it with rein_start, and answer each step with rein_answer until kind is done. Follow the program instead of guessing."
)]
impl ServerHandler for Host {}

/// Serves MCP on stdio until the client closes it.
pub fn serve() -> u8 {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: cannot start the runtime: {e}");
            return 1;
        }
    };
    let result: Result<(), Box<dyn std::error::Error>> = runtime.block_on(async {
        Host::new().serve(rmcp::transport::stdio()).await?.waiting().await?;
        Ok(())
    });
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod tests;
