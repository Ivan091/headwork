//! The session's transcript, `<claude dir>/projects/<folder key>/<session>.jsonl`, in the lines headwork reads.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use headwork_core::update::format_utc;
use serde_json::{Value, json};

use crate::Error;

/// What every response is said to have cost.
const USAGE: [(&str, u64); 4] = [
    ("input_tokens", 100),
    ("cache_creation_input_tokens", 200),
    ("cache_read_input_tokens", 1000),
    ("output_tokens", 50),
];

/// One session's transcript.
#[derive(Debug)]
pub(crate) struct Transcript {
    path: PathBuf,
    session: String,
    cwd: String,
    model: String,
    written: u64,
}

impl Transcript {
    /// The transcript of `session` working in `cwd`, under `claude_dir`; `model` is the alias it was started with.
    pub(crate) fn new(claude_dir: &Path, session: &str, cwd: &Path, model: Option<&str>) -> Self {
        let cwd = cwd.display().to_string();
        let key: String = cwd
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        Self {
            path: claude_dir
                .join("projects")
                .join(key)
                .join(format!("{session}.jsonl")),
            session: session.to_owned(),
            cwd,
            model: model_id(model),
            written: 0,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// A line the user wrote.
    pub(crate) fn user(&mut self, text: &str) -> Result<(), Error> {
        self.append("user", &json!({ "role": "user", "content": text }))
    }

    /// A response of the model, with its usage.
    pub(crate) fn assistant(&mut self, text: &str) -> Result<(), Error> {
        let usage: serde_json::Map<String, Value> = USAGE
            .iter()
            .map(|&(name, tokens)| (name.to_owned(), tokens.into()))
            .collect();
        let id = format!("msg_{}_{}_{}", self.session, now_ms(), self.written);
        self.append(
            "assistant",
            &json!({
                "id": id,
                "role": "assistant",
                "model": self.model,
                "content": [{ "type": "text", "text": text }],
                "usage": usage,
            }),
        )
    }

    fn append(&mut self, kind: &str, message: &Value) -> Result<(), Error> {
        self.written += 1;
        let line = json!({
            "type": kind,
            "timestamp": format_utc(now_ms()),
            "sessionId": self.session,
            "cwd": self.cwd,
            "uuid": format!("{}-{}-{}", self.session, now_ms(), self.written),
            "message": message,
        });
        let what = format!("writing the transcript {}", self.path.display());
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder).map_err(Error::io(what.clone()))?;
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut file| writeln!(file, "{line}"))
            .map_err(Error::io(what))
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

fn model_id(alias: Option<&str>) -> String {
    match alias {
        Some("haiku") => "claude-haiku-5-5",
        Some("opus") => "claude-opus-5-6",
        Some("fable") => "claude-fable-5-2",
        Some("sonnet") | None => "claude-sonnet-5-6",
        Some(other) => other,
    }
    .to_owned()
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use super::Transcript;
    use crate::test_tmp::tempdir;
    use headwork_core::usage::{parse_line, transcript_of};

    #[test]
    fn headwork_reads_each_response_and_its_tokens() {
        let dir = tempdir();
        let mut transcript = Transcript::new(dir.path(), "id-1", dir.path(), Some("opus"));
        transcript.user("do it").unwrap();
        transcript.assistant("one").unwrap();
        transcript.assistant("two").unwrap();
        let session = transcript_of(transcript.path()).unwrap().session_id;
        assert_eq!(session, "id-1", "named after the session");
        let text = std::fs::read_to_string(transcript.path()).unwrap();
        let read: Vec<_> = text.lines().filter_map(parse_line).collect();
        assert_eq!(read.len(), 2, "the responses: {text}");
        assert_ne!(read[0].message_id, read[1].message_id, "counted apart");
        assert_eq!(read[0].model, "claude-opus-5-6", "model");
        assert_eq!(
            (read[0].tokens.input, read[0].tokens.output),
            (100, 50),
            "tokens"
        );
        assert_eq!(read[0].tokens.cache_read, 1000, "cache read");
    }
}
