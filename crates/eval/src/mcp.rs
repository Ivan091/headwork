//! A stdio client of `headwork mcp`.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use headwork_adapters::spawn::Logged as _;
use serde_json::{Value, json};

use crate::Error;

const PROTOCOL: &str = "2025-06-18";

/// One running server.
#[derive(Debug)]
pub(crate) struct Client {
    server: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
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
        let mut client = Self {
            server,
            input,
            output: BufReader::new(output),
            sent: 0,
        };
        client.request(
            "initialize",
            &json!({ "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": { "name": "fake-claude" } }),
        )?;
        client.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
        Ok(client)
    }

    /// Calls a tool and returns its text and whether it failed.
    pub(crate) fn call(&mut self, tool: &str, arguments: &Value) -> Result<(String, bool), Error> {
        let result = self.request(
            "tools/call",
            &json!({ "name": tool, "arguments": arguments }),
        )?;
        let text = result["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        Ok((text, result["isError"].as_bool().unwrap_or(false)))
    }

    /// Closes the server's input and waits for it, so what it does after its last answer, such as a close, is done.
    pub(crate) fn finish(self) -> Result<(), Error> {
        let Self {
            mut server, input, ..
        } = self;
        drop(input);
        server
            .wait()
            .map_err(Error::io("waiting for the MCP server"))?;
        Ok(())
    }

    fn send(&mut self, message: &Value) -> Result<(), Error> {
        writeln!(self.input, "{message}")
            .and_then(|()| self.input.flush())
            .map_err(Error::io("writing to the MCP server"))
    }

    fn request(&mut self, method: &str, params: &Value) -> Result<Value, Error> {
        self.sent += 1;
        let id = self.sent;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        loop {
            let mut line = String::new();
            let read = self
                .output
                .read_line(&mut line)
                .map_err(Error::io("reading from the MCP server"))?;
            if read == 0 {
                return Err(Error::Mcp(format!("it ended before answering `{method}`")));
            }
            let message: Value = serde_json::from_str(&line)
                .map_err(|error| Error::Mcp(format!("`{}` is not JSON: {error}", line.trim())))?;
            if message["id"].as_u64() != Some(id) {
                continue;
            }
            return message
                .get("result")
                .cloned()
                .ok_or_else(|| Error::Mcp(format!("`{method}` failed: {}", message["error"])));
        }
    }
}
