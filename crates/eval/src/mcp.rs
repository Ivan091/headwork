//! A stdio client of `headwork mcp`.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::Duration;

use headwork_adapters::spawn::Logged as _;
use serde_json::{Value, json};

use crate::Error;

/// How often a wait for an answer looks for a reason to give up.
const POLL: Duration = Duration::from_millis(100);

const PROTOCOL: &str = "2025-06-18";

/// One running server. Dropping it closes the server's input and does not wait for it.
#[derive(Debug)]
pub(crate) struct Client {
    input: ChildStdin,
    output: Receiver<std::io::Result<String>>,
    sent: u64,
}

impl Client {
    /// Starts `<exe> mcp` and greets it.
    pub(crate) fn start(exe: &Path) -> Result<Self, Error> {
        let mut server = Command::new(exe)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn_logged()
            .map_err(Error::io("starting the MCP server"))?;
        let (Some(input), Some(output)) = (server.stdin.take(), server.stdout.take()) else {
            return Err(Error::Mcp("it has no pipes".to_owned()));
        };
        let (send, answers) = channel();
        drop(thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                if send.send(line).is_err() {
                    return;
                }
            }
        }));
        let mut client = Self {
            input,
            output: answers,
            sent: 0,
        };
        let hello = json!({ "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": { "name": "fake-claude" } });
        client.request("initialize", &hello, || false)?;
        client.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
        Ok(client)
    }

    /// Calls a tool and returns its text and whether it failed; `None` when `give_up` said so before the answer came.
    pub(crate) fn call(
        &mut self,
        tool: &str,
        arguments: &Value,
        give_up: impl FnMut() -> bool,
    ) -> Result<Option<(String, bool)>, Error> {
        let params = json!({ "name": tool, "arguments": arguments });
        let result = self.request("tools/call", &params, give_up)?;
        Ok(result.map(|result| {
            let text = result["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            (text, result["isError"].as_bool().unwrap_or(false))
        }))
    }

    fn send(&mut self, message: &Value) -> Result<(), Error> {
        writeln!(self.input, "{message}")
            .and_then(|()| self.input.flush())
            .map_err(Error::io("writing to the MCP server"))
    }

    fn request(
        &mut self,
        method: &str,
        params: &Value,
        mut give_up: impl FnMut() -> bool,
    ) -> Result<Option<Value>, Error> {
        self.sent += 1;
        let id = self.sent;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        loop {
            let line = match self.output.recv_timeout(POLL) {
                Ok(line) => line.map_err(Error::io("reading from the MCP server"))?,
                Err(RecvTimeoutError::Timeout) if give_up() => return Ok(None),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::Mcp(format!("it ended before answering `{method}`")));
                }
            };
            let message: Value = serde_json::from_str(&line)
                .map_err(|error| Error::Mcp(format!("`{}` is not JSON: {error}", line.trim())))?;
            if message["id"].as_u64() != Some(id) {
                continue;
            }
            return message
                .get("result")
                .cloned()
                .map(Some)
                .ok_or_else(|| Error::Mcp(format!("`{method}` failed: {}", message["error"])));
        }
    }
}
