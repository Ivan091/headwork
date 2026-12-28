use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use headwork_adapters::host::zellij::{Client, Clock, ListedPane, Runner, Zellij, parse_panes};
use headwork_adapters::host::{HostError, PaneId, PaneTree, SurfaceId, WorkspaceId};

/// A failure message the recorder answers as a command that did not finish in time.
pub(crate) const TIMED_OUT: &str = "<timed out>";

#[derive(Debug, Default)]
pub(crate) struct Recorder {
    pub(crate) answers: RefCell<VecDeque<Result<String, String>>>,
    pub(crate) then_always: Option<Result<String, String>>,
    pub(crate) calls: std::rc::Rc<RefCell<Vec<String>>>,
    pub(crate) attached: RefCell<Vec<String>>,
    pub(crate) no_hidden_client: bool,
    pub(crate) touch_error: Option<String>,
    pub(crate) would_hide: bool,
    pub(crate) cached: Vec<(String, String)>,
}

impl Recorder {
    pub(crate) fn answering(answers: &[&str]) -> Self {
        Self {
            answers: RefCell::new(answers.iter().map(|a| Ok((*a).to_owned())).collect()),
            ..Self::default()
        }
    }

    pub(crate) fn then_failing(self, message: &str) -> Self {
        self.answers.borrow_mut().push_back(Err(message.to_owned()));
        self
    }

    pub(crate) fn then_answering(self, text: &str) -> Self {
        self.answers.borrow_mut().push_back(Ok(text.to_owned()));
        self
    }

    pub(crate) fn always_failing(self, message: &str) -> Self {
        Self {
            then_always: Some(Err(message.to_owned())),
            ..self
        }
    }

    pub(crate) fn always_answering(self, text: &str) -> Self {
        Self {
            then_always: Some(Ok(text.to_owned())),
            ..self
        }
    }

    pub(crate) fn asked(&self, what: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| call.contains(what))
            .count()
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .filter(|call| !call.starts_with("[touch]") && !call.starts_with("[client left]"))
            .cloned()
            .collect()
    }
}

impl Runner for &Recorder {
    fn would_hide_sessions(&self) -> bool {
        self.would_hide
    }

    fn cached_session_name(&self, id: &str) -> Option<String> {
        self.cached
            .iter()
            .find(|(cached, _)| cached == id)
            .map(|(_, name)| name.clone())
    }

    fn run(&self, pane: Option<&str>, args: &[&str]) -> Result<String, HostError> {
        let line = args.join(" ");
        let shown = pane.map_or_else(|| line.clone(), |pane| format!("[pane {pane}] {line}"));
        self.calls.borrow_mut().push(shown);
        let answer = self.answers.borrow_mut().pop_front();
        match answer.or_else(|| self.then_always.clone()) {
            Some(Err(message)) if message == TIMED_OUT => Err(HostError::TimedOut {
                command: line,
                message,
            }),
            Some(Err(message)) => Err(HostError::Failed {
                command: line,
                message,
            }),
            Some(Ok(text)) => Ok(text),
            None => Ok(String::new()),
        }
    }

    fn attach(&self, session: &str, cwd: &Path) -> Result<(), HostError> {
        self.attached
            .borrow_mut()
            .push(format!("{session} in {}", cwd.display()));
        Ok(())
    }

    fn hidden_client(&self, session: &str) -> Result<Client, HostError> {
        self.calls
            .borrow_mut()
            .push(format!("[hidden client] {session}"));
        if self.no_hidden_client {
            return Err(HostError::Missing("no hidden client here".to_owned()));
        }
        let calls = std::rc::Rc::clone(&self.calls);
        let left = format!("[client left] {session}");
        Ok(Client::watched(move || calls.borrow_mut().push(left)))
    }

    fn attach_with_layout(
        &self,
        session: &str,
        cwd: &Path,
        layout: &Path,
    ) -> Result<Client, HostError> {
        self.attached.borrow_mut().push(format!(
            "{session} in {} with {}",
            cwd.display(),
            layout.display()
        ));
        Ok(Client::none())
    }

    fn touch_client(&self, session: &str, _wait: Duration) -> Result<(), HostError> {
        self.calls.borrow_mut().push(format!("[touch] {session}"));
        self.touch_error
            .as_ref()
            .map_or(Ok(()), |message| Err(HostError::Missing(message.clone())))
    }
}

pub(crate) fn host<'a>(recorder: &'a Recorder, labels: &Path) -> Zellij<&'a Recorder> {
    Zellij::new(recorder, labels.to_path_buf())
        .with_shell(PathBuf::from("bash"))
        .with_clock(Box::new(TestClock::default()))
}

/// A clock that moves only when somebody waits by it; its clones share the time.
#[derive(Debug, Clone, Default)]
pub(crate) struct TestClock(std::sync::Arc<std::sync::Mutex<Duration>>);

impl Clock for TestClock {
    fn now(&self) -> Duration {
        *self.0.lock().unwrap()
    }

    fn sleep(&self, pause: Duration) {
        *self.0.lock().unwrap() += pause;
    }
}

pub(crate) fn json_pane(
    id: u32,
    title: &str,
    command: Option<&str>,
    geometry: (i32, i32, i32, i32),
    status: &str,
) -> String {
    let (x, y, columns, rows) = geometry;
    let command = command.map_or_else(|| "null".to_owned(), |c| format!("{c:?}"));
    format!(
        r#"{{"id":{id},"is_plugin":false,"is_floating":false,"exited":false,"title":{title:?},"pane_x":{x},"pane_y":{y},
        "pane_columns":{columns},"pane_rows":{rows},"terminal_command":{command},"pane_cwd":"C:\\Code",
        "attention":{{"status":{status:?},"text":"","detail":{{"kind":null}}}}}}"#
    )
}

pub(crate) fn plugin() -> String {
    r#"{"id":2,"is_plugin":true,"is_floating":false,"exited":false,"title":"tab-bar","pane_x":0,"pane_y":0,
    "pane_columns":50,"pane_rows":1,"terminal_command":null,"attention":{"status":"Idle","text":"","detail":{}}}"#
        .to_owned()
}

pub(crate) fn listing(panes: &[String]) -> String {
    format!("[{}]", panes.join(","))
}

pub(crate) fn parsed(panes: &[String]) -> Vec<ListedPane> {
    parse_panes(&listing(panes)).unwrap()
}

pub(crate) fn leaf(session: &str, surfaces: &[u32]) -> PaneTree {
    PaneTree::Leaf {
        pane: PaneId(format!("{session}:{}", surfaces.first().unwrap())),
        surfaces: surfaces
            .iter()
            .map(|n| SurfaceId(format!("{session}:{n}")))
            .collect(),
    }
}

pub(crate) fn ws() -> WorkspaceId {
    WorkspaceId("hw".to_owned())
}

pub(crate) fn surface(n: u32) -> SurfaceId {
    SurfaceId(format!("hw:{n}"))
}

pub(crate) const CLIENTS_HEADER: &str = "CLIENT_ID  ZELLIJ_PANE_ID RUNNING_COMMAND\n";
pub(crate) const CLIENTS_ONE: &str =
    "CLIENT_ID  ZELLIJ_PANE_ID RUNNING_COMMAND\n10         plugin_8       zellij:session-manager\n";

pub(crate) fn projects<'a>(recorder: &'a Recorder, labels: &Path) -> Zellij<&'a Recorder> {
    host(recorder, labels).with_project_sessions(true)
}

pub(crate) fn ready() -> String {
    listing(&[plugin(), json_pane(0, "bash", None, (0, 1, 50, 48), "Idle")])
}

pub(crate) struct Sessions {
    live: Vec<String>,
    exited: Vec<String>,
}

pub(crate) fn live(names: &[&str]) -> Sessions {
    Sessions {
        live: names.iter().map(|name| (*name).to_owned()).collect(),
        exited: Vec::new(),
    }
}

impl Sessions {
    pub(crate) fn exited(mut self, names: &[&str]) -> Self {
        self.exited = names.iter().map(|name| (*name).to_owned()).collect();
        self
    }

    pub(crate) fn text(&self) -> String {
        let live = self
            .live
            .iter()
            .map(|name| format!("{name} [Created 1m ago]\n"));
        let exited = self
            .exited
            .iter()
            .map(|name| format!("{name} [Created 1h ago] (EXITED - attach to resurrect)\n"));
        live.chain(exited).collect()
    }
}

pub(crate) fn tabbed(pane: &str, tab: u32) -> String {
    pane.replacen(
        "\"is_plugin\":false",
        &format!("\"is_plugin\":false,\"tab_id\":{tab}"),
        1,
    )
}

pub(crate) fn tabs(listed: &[(u32, u32, &str)]) -> String {
    let items: Vec<String> = listed
        .iter()
        .map(|(id, position, name)| {
            format!(r#"{{"tab_id":{id},"position":{position},"name":{name:?}}}"#)
        })
        .collect();
    format!("[{}]", items.join(","))
}

pub(crate) fn pane_in_tab(tab: u32) -> String {
    listing(&[tabbed(
        &json_pane(tab, "bash", None, (0, 1, 50, 48), "Idle"),
        tab,
    )])
}

pub(crate) fn rule(columns: usize) -> String {
    "\u{2500}".repeat(columns)
}

pub(crate) fn glued_claude_bottom() -> String {
    format!(
        "\u{25cf} You answered Red.\n\n\u{276f} hi\n{}\u{276f}\u{a0}\n{}  \u{1f343} Haiku 5\n  auto\n",
        rule(10),
        rule(10)
    )
}
