//! `dash`: the agent graph as a web page (`docs/dashboard.md`, milestone D2), served on loopback only; `tailscale serve`
//! may forward to it from the user's tailnet (section 8b).
//!
//! [`reach`] tells how a request arrived (pure: its `Host` must name this loopback port, or a tailnet name with the login
//! `tailscale serve` sets, so a page elsewhere cannot reach the server through DNS rebinding); [`route_reached`] turns it
//! into a [`Route`] (the method, the path and query); [`answer`] reads the
//! store through a read-only connection and makes the response. The page and its vendored scripts are built in. The
//! only writes are the backlog's `POST` routes of [`super::dash_write`], each admitted by its origin, fetch site, JSON
//! type and the dashboard's token, kept across runs.

use std::fmt::Write as _;
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use headwork_core::backlog::{BacklogItem, BacklogOwner, BacklogStatus, ItemStatus};
use headwork_core::digest::waiting_items;
use headwork_core::graph::{Edge, Node, Shape, task_node};
use headwork_core::kanban::{EpicTag, epic_tags_of};
use headwork_store::{
    BacklogFilter, HISTORY_LIMIT_MAX, HistoryCursor, HistoryFilter, HistoryPage, SpendOf, Store,
    TaskId,
};

use crate::ops::dash_write::{self, WriteHeaders, WritePath, Writes};
use crate::ops::install::Stamp;
use serde::Serialize;

use crate::ops::graph::{GraphQuery, Orchestrator, Which, graph};

/// The port `headwork dash` listens on unless told otherwise.
pub const DEFAULT_PORT: u16 = 8740;
/// How long a probe waits for the port to answer.
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(300);
/// How many requests are answered at once.
const WORKERS: usize = 4;
/// How many live streams may be open at once; each holds a thread.
const STREAMS_MAX: usize = 8;
/// How often a stream looks for new events.
const STREAM_POLL: std::time::Duration = std::time::Duration::from_secs(1);
/// After how many quiet polls a stream sends a keep-alive line.
const STREAM_PINGS_EVERY: u32 = 15;
/// How often the server looks at the installed program.
const BUILD_POLL: std::time::Duration = std::time::Duration::from_secs(5);
/// How often the server looks at its token file, for a rotation or a lost file.
pub const TOKEN_POLL: std::time::Duration = std::time::Duration::from_secs(2);
/// How long a replacement server keeps trying to take the port from the one it replaces.
const TAKEOVER_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// How long a replacement server waits between tries.
const TAKEOVER_STEP: std::time::Duration = std::time::Duration::from_millis(250);

/// A file the page loads, built into the binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    /// Its path under `/`.
    pub path: &'static str,
    /// Its media type.
    pub content_type: &'static str,
    /// Its bytes.
    pub body: &'static str,
}

/// The page, its script and style, and the vendored graph library (`dash/VENDOR.md`).
pub const ASSETS: &[Asset] = &[
    Asset {
        path: "/",
        content_type: "text/html; charset=utf-8",
        body: include_str!("../../../../dash/index.html"),
    },
    Asset {
        path: "/app.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/app.js"),
    },
    Asset {
        path: "/style.css",
        content_type: "text/css; charset=utf-8",
        body: include_str!("../../../../dash/style.css"),
    },
    Asset {
        path: "/vendor/cytoscape.min.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/vendor/cytoscape.min.js"),
    },
    Asset {
        path: "/vendor/layout-base.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/vendor/layout-base.js"),
    },
    Asset {
        path: "/vendor/cose-base.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/vendor/cose-base.js"),
    },
    Asset {
        path: "/vendor/cytoscape-fcose.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/vendor/cytoscape-fcose.js"),
    },
    Asset {
        path: "/backlog.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/backlog.js"),
    },
    Asset {
        path: "/kanban.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/kanban.js"),
    },
    Asset {
        path: "/kanban.css",
        content_type: "text/css; charset=utf-8",
        body: include_str!("../../../../dash/kanban.css"),
    },
    Asset {
        path: "/markdown.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/markdown.js"),
    },
    Asset {
        path: "/ticket.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/ticket.js"),
    },
    Asset {
        path: "/ticket.css",
        content_type: "text/css; charset=utf-8",
        body: include_str!("../../../../dash/ticket.css"),
    },
    Asset {
        path: "/history.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/history.js"),
    },
    Asset {
        path: "/history.css",
        content_type: "text/css; charset=utf-8",
        body: include_str!("../../../../dash/history.css"),
    },
    Asset {
        path: "/machine.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/machine.js"),
    },
    Asset {
        path: "/machine.css",
        content_type: "text/css; charset=utf-8",
        body: include_str!("../../../../dash/machine.css"),
    },
    Asset {
        path: "/token.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/token.js"),
    },
    Asset {
        path: "/untangle.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../dash/untangle.js"),
    },
];

/// What a request asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// A built-in file.
    Asset(&'static Asset),
    /// The graph: `/api/graph?at=<time>&scope=<live|all|task:<name>>`.
    Graph(GraphQuery),
    /// One node's details: `/api/node/<percent-encoded id>`.
    Node(String),
    /// The events after an id, oldest first: `/api/events?since=<id>&limit=<n>`.
    Events {
        /// The last event id the page has.
        since: i64,
        /// At most this many.
        limit: u32,
    },
    /// The span of the event log: `/api/range`.
    Range,
    /// The gate slots of each class, holders and waiters: `/api/gates`.
    Gates,
    /// The Machine panel: mode, newest park and its resume summary, the tick's waiting asks:
    /// `/api/machine` ([`super::dash_machine`]).
    Machine,
    /// The backlog and the ids waiting on the user: `/api/backlog?state=&project=&owner=`.
    Backlog(BacklogQuery),
    /// The kanban board: `/api/kanban?project=&recent_days=<n>`.
    Kanban(KanbanQuery),
    /// What the Review panel shows for an item: `/api/items/<id>/analysis`.
    Analysis(i64),
    /// An item's ticket page: the item with its tasks, pull requests, reviews and asks.
    Item(i64),
    /// The file a preview or render of an item points at: `/api/items/<id>/outputs/<output id>/file`.
    OutputFile {
        /// The item.
        item: i64,
        /// The output, which must belong to the item and record a path.
        output: i64,
    },
    /// The text of a text output of an item, read only: `/api/items/<id>/outputs/<output id>/view` ([`super::output_view`]).
    OutputView {
        /// The item.
        item: i64,
        /// The output, which must belong to the item and be of a text kind.
        output: i64,
    },
    /// The finished items, newest first, in pages: `/api/history?project=&epic=&outcome=&from=&to=&q=&after=&limit=`.
    History(HistoryQuery),
    /// Server-sent events: a `change` naming the newest event id whenever the log grows: `/api/stream`.
    Stream,
    /// A backlog write: `POST` to a path of [`WritePath`], answered by [`Writes::answer`].
    Write(WritePath),
    /// Anything else.
    NotFound,
    /// A method other than `GET`, or a `POST` to a path that takes none.
    MethodNotAllowed,
    /// A `Host` header that does not name this server, or none.
    BadHost,
    /// A query that does not parse.
    BadRequest(String),
}

/// What `/api/kanban` is asked for: one project, and how many days the Finished strip looks back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KanbanQuery {
    /// Only this project.
    pub project: Option<String>,
    /// Items finished within this many days are on the Finished strip.
    pub recent_days: u32,
}

impl Default for KanbanQuery {
    fn default() -> Self {
        Self {
            project: None,
            recent_days: RECENT_DAYS,
        }
    }
}

/// The days the Finished strip looks back by default.
const RECENT_DAYS: u32 = 2;

/// The most days the Finished strip may look back.
const RECENT_DAYS_MAX: u32 = 30;

/// What `/api/history` is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryQuery {
    /// The filters and the page.
    pub filter: HistoryFilter,
}

/// What `/api/backlog` is asked for: the items of some statuses (the open ones by default, every status when empty), of one
/// project and one owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklogQuery {
    /// The statuses wanted; empty for every status.
    pub statuses: Vec<ItemStatus>,
    /// Only this project.
    pub project: Option<String>,
    /// Only this owner.
    pub owner: Option<BacklogOwner>,
}

impl Default for BacklogQuery {
    fn default() -> Self {
        Self {
            statuses: ItemStatus::OPEN.to_vec(),
            project: None,
            owner: None,
        }
    }
}

/// Whether something already listens on the loopback `port`.
#[must_use]
pub fn is_serving(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &SocketAddr::new(IpAddr::from([127, 0, 0, 1]), port),
        PROBE_TIMEOUT,
    )
    .is_ok()
}

/// Asks the system to open `url` in the default browser; a failure only means the user opens it by hand.
pub fn open_in_browser(url: &str) {
    let launched = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    drop(launched);
}

/// Starts the dashboard by default.
///
/// When `[dash]` is `enabled` and nothing listens on `port`, starts a detached `headwork dash` ([`ensure_args`]) that
/// outlives the caller; the server takes the token saved for the port (or makes one) and, with `open`, opens its page
/// once it has bound the port and saved the token, so no page waits on a server that is not there yet. A page already
/// served is left alone. Returns whether a server was started; a failure to start only means the user runs `headwork dash` by hand.
#[must_use]
pub fn ensure(
    config: &headwork_core::config::DashConfig,
    home: &crate::home::Home,
    exe: &Path,
) -> bool {
    if !config.enabled || is_serving(config.port) {
        return false;
    }
    let mut command = std::process::Command::new(exe);
    command
        .args(ensure_args(config))
        .env(crate::home::HOME_VAR, home.root())
        .current_dir(home.root());
    headwork_adapters::proc::spawn_detached(&mut command).is_ok()
}

/// The event the tick logs when it started the dashboard while the orchestrator is off, with its `port`.
pub const EVENT_DASH_STARTED: &str = "dash-started";

/// How the tick keeps the dashboard running while `[orchestrator] enabled` is false: whether a page is served on a port,
/// and starting a server there. [`SystemDash`] in production, a fake in tests.
pub trait DashStarter: std::fmt::Debug {
    /// Whether something listens on the loopback `port`.
    fn serving(&self, port: u16) -> bool;
    /// Starts a detached `headwork dash --port <port>` over `home` that opens no browser; whether it started.
    fn start(&self, home: &crate::home::Home, exe: &Path, port: u16) -> bool;
}

/// The real machine: [`is_serving`], and a detached server as [`ensure`] starts one, without `--open`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemDash;

impl DashStarter for SystemDash {
    fn serving(&self, port: u16) -> bool {
        is_serving(port)
    }

    fn start(&self, home: &crate::home::Home, exe: &Path, port: u16) -> bool {
        let mut command = std::process::Command::new(exe);
        command
            .args(server_args(port, ServerStart::default()))
            .env(crate::home::HOME_VAR, home.root())
            .current_dir(home.root());
        headwork_adapters::proc::spawn_detached(&mut command).is_ok()
    }
}

/// The arguments of the server [`ensure`] starts: its port, and `--open` when `[dash] open` is set.
#[must_use]
pub fn ensure_args(config: &headwork_core::config::DashConfig) -> Vec<String> {
    server_args(
        config.port,
        ServerStart {
            takeover: false,
            open: config.open,
        },
    )
}

/// How headwork starts a `headwork dash` of its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerStart {
    /// Keep trying to take the port from the server this one replaces.
    pub takeover: bool,
    /// Open the page once the server listens.
    pub open: bool,
}

/// The arguments of a `headwork dash` started by headwork itself on `port`.
#[must_use]
pub fn server_args(port: u16, start: ServerStart) -> Vec<String> {
    let mut args = vec!["dash".to_owned(), "--port".to_owned(), port.to_string()];
    for (on, flag) in [(start.takeover, "--takeover"), (start.open, "--open")] {
        if on {
            args.push(flag.to_owned());
        }
    }
    args
}

/// The header `tailscale serve` sets to the login of the tailnet user a forwarded request comes from. It strips any copy a
/// client sends, and sets none for Funnel (public) traffic or a tagged device.
pub const TAILSCALE_LOGIN: &str = "Tailscale-User-Login";

/// The headers that say how a request reached the server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Arrival<'a> {
    /// `Host`.
    pub host: Option<&'a str>,
    /// [`TAILSCALE_LOGIN`].
    pub login: Option<&'a str>,
}

/// How a request reached the server (`docs/dashboard.md`, section 8b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach<'a> {
    /// Straight to loopback: `Host` is `127.0.0.1:<port>` or `localhost:<port>`, whatever other headers it carries.
    Loopback,
    /// Through `tailscale serve` from a tailnet user: the tailnet name the browser asked for (`<machine>.<tailnet>.ts.net`,
    /// with the HTTPS port when it is not 443), so the page's origin is `https://<name>`.
    Tailnet(&'a str),
}

/// Whether `host` is a tailnet name `tailscale serve` answers on. Pure.
///
/// That is `<machine>.<tailnet>.ts.net` in lowercase letters, digits and hyphens, optionally followed by `:<port>` for an
/// HTTPS port other than 443 (browsers leave the default port out of `Host` and `Origin`, so `:443` is refused).
#[must_use]
pub fn is_tailnet_host(host: &str) -> bool {
    let (name, port_ok) = host.split_once(':').map_or((host, true), |(name, port)| {
        let port_ok = port.bytes().all(|b| b.is_ascii_digit())
            && port
                .parse::<u16>()
                .is_ok_and(|port| port != 0 && port != 443);
        (name, port_ok)
    });
    let Some(machine_and_tailnet) = name.strip_suffix(".ts.net") else {
        return false;
    };
    let labels: Vec<&str> = machine_and_tailnet.split('.').collect();
    port_ok
        && labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// How a request with these headers reached the server on `port`, or `None` when its `Host` names neither this loopback
/// port nor a tailnet name. Pure.
///
/// A tailnet name counts only with a non-empty [`TAILSCALE_LOGIN`]: only `tailscale serve` sets it for a tailnet user, so
/// Funnel traffic and a page that rebinds a name of its own are refused. `tailscale serve` forwards the `Host` the browser
/// sent, so that is the one rule.
#[must_use]
pub fn reach<'a>(arrival: &Arrival<'a>, port: u16) -> Option<Reach<'a>> {
    let host = arrival.host?;
    if host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}") {
        return Some(Reach::Loopback);
    }
    let from_tailnet_user = arrival.login.is_some_and(|login| !login.trim().is_empty());
    (from_tailnet_user && is_tailnet_host(host)).then_some(Reach::Tailnet(host))
}

/// The route for a request that came straight to loopback: its method, its URL (path and query), its `Host` header and
/// the port served.
#[must_use]
pub fn route(method: &str, url: &str, host: Option<&str>, port: u16) -> Route {
    let arrival = Arrival {
        host,
        ..Arrival::default()
    };
    route_reached(method, url, reach(&arrival, port))
}

/// The route for a request that reached the server as `reached` ([`reach`]): [`Route::BadHost`] when it did not.
#[must_use]
pub fn route_reached(method: &str, url: &str, reached: Option<Reach<'_>>) -> Route {
    if reached.is_none() {
        return Route::BadHost;
    }
    if method == "POST" {
        return WritePath::of(url).map_or(Route::MethodNotAllowed, Route::Write);
    }
    if method != "GET" {
        return Route::MethodNotAllowed;
    }
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    if let Some(asset) = ASSETS.iter().find(|asset| asset.path == path) {
        return Route::Asset(asset);
    }
    if path == "/api/graph" {
        return graph_query(query).map_or_else(Route::BadRequest, Route::Graph);
    }
    if path == "/api/range" {
        return Route::Range;
    }
    if path == "/api/gates" {
        return Route::Gates;
    }
    if path == "/api/machine" {
        return if query.is_empty() {
            Route::Machine
        } else {
            Route::BadRequest("no parameters".to_owned())
        };
    }
    if path == "/api/backlog" {
        return backlog_query(query).map_or_else(Route::BadRequest, Route::Backlog);
    }
    if path == "/api/kanban" {
        return kanban_query(query).map_or_else(Route::BadRequest, Route::Kanban);
    }
    if let Some(id) = path
        .strip_prefix("/api/items/")
        .and_then(|rest| rest.strip_suffix("/analysis"))
    {
        return match id.parse::<i64>() {
            Ok(id) if query.is_empty() && id > 0 => Route::Analysis(id),
            Ok(_) | Err(_) => Route::BadRequest("an item id and no parameters".to_owned()),
        };
    }
    if let Some((rest, view)) = path.strip_prefix("/api/items/").and_then(|rest| {
        rest.strip_suffix("/file")
            .map(|rest| (rest, false))
            .or_else(|| rest.strip_suffix("/view").map(|rest| (rest, true)))
    }) {
        let ids = rest.split('/').collect::<Vec<_>>();
        if let [item, "outputs", output] = ids.as_slice()
            && query.is_empty()
            && let (Ok(item), Ok(output)) = (item.parse::<i64>(), output.parse::<i64>())
            && item > 0
            && output > 0
        {
            return if view {
                Route::OutputView { item, output }
            } else {
                Route::OutputFile { item, output }
            };
        }
        return Route::BadRequest("an item id, an output id and no parameters".to_owned());
    }
    if let Some(id) = path
        .strip_prefix("/api/items/")
        .filter(|rest| !rest.is_empty() && !rest.contains('/'))
    {
        return match id.parse::<i64>() {
            Ok(id) if query.is_empty() && id > 0 => Route::Item(id),
            Ok(_) | Err(_) => Route::BadRequest("an item id and no parameters".to_owned()),
        };
    }
    if path == "/api/history" {
        return history_query(query).map_or_else(Route::BadRequest, Route::History);
    }
    if path == "/api/stream" {
        return Route::Stream;
    }
    if path == "/api/events" {
        return events_query(query).map_or_else(Route::BadRequest, |(since, limit)| {
            Route::Events { since, limit }
        });
    }
    if let Some(id) = path.strip_prefix("/api/node/") {
        return decode(id).map_or_else(
            || Route::BadRequest("a node id that does not decode".to_owned()),
            Route::Node,
        );
    }
    Route::NotFound
}

fn graph_query(query: &str) -> Result<GraphQuery, String> {
    let mut found = GraphQuery::default();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = decode(value).ok_or_else(|| format!("`{key}` does not decode"))?;
        match key {
            "at" if !value.is_empty() => found.at = Some(value),
            "at" => {}
            "scope" => {
                found.which = match value.as_str() {
                    "live" | "" => Which::Live,
                    "all" => Which::All,
                    other => match other.strip_prefix("task:") {
                        Some(name) if !name.is_empty() => Which::Task(name.to_owned()),
                        _ => {
                            return Err(format!(
                                "unknown scope `{other}`: live, all or task:<name>"
                            ));
                        }
                    },
                };
            }
            other => return Err(format!("unknown parameter `{other}`")),
        }
    }
    Ok(found)
}

fn kanban_query(query: &str) -> Result<KanbanQuery, String> {
    let mut found = KanbanQuery::default();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = decode(value).ok_or_else(|| format!("`{key}` does not decode"))?;
        match key {
            "project" if !value.is_empty() => found.project = Some(value),
            "project" => {}
            "recent_days" => {
                found.recent_days = value
                    .parse::<u32>()
                    .ok()
                    .filter(|days| (1..=RECENT_DAYS_MAX).contains(days))
                    .ok_or_else(|| {
                        format!("`recent_days` is not a count from 1 to {RECENT_DAYS_MAX}: {value}")
                    })?;
            }
            other => return Err(format!("unknown parameter `{other}`")),
        }
    }
    Ok(found)
}

fn history_date(key: &str, value: &str) -> Result<Option<String>, String> {
    if value.is_empty() {
        return Ok(None);
    }
    headwork_core::backlog::BacklogDate::parse(value)
        .map(|date| Some(date.to_string()))
        .map_err(|_| format!("`{key}` is not a date YYYY-MM-DD: {value}"))
}

fn history_query(query: &str) -> Result<HistoryQuery, String> {
    let mut filter = HistoryFilter::default();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = decode(value).ok_or_else(|| format!("`{key}` does not decode"))?;
        match key {
            "project" if !value.is_empty() => filter.project = Some(value),
            "epic" if !value.is_empty() => {
                filter.epic = Some(
                    value
                        .parse::<i64>()
                        .ok()
                        .filter(|id| *id > 0)
                        .ok_or_else(|| format!("`epic` is not an item id: {value}"))?,
                );
            }
            "outcome" => {
                filter.outcome = match value.as_str() {
                    "" | "all" => None,
                    "done" => Some(ItemStatus::Done),
                    "cancelled" => Some(ItemStatus::Cancelled),
                    _ => return Err(format!("`outcome` is done, cancelled or all: {value}")),
                };
            }
            "from" => filter.from = history_date(key, &value)?,
            "to" => filter.to = history_date(key, &value)?,
            "q" if !value.is_empty() => filter.text = Some(value),
            "after" if !value.is_empty() => {
                filter.after = Some(
                    HistoryCursor::parse(&value)
                        .ok_or_else(|| format!("`after` is not a cursor: {value}"))?,
                );
            }
            "limit" => {
                filter.limit = value
                    .parse::<usize>()
                    .ok()
                    .filter(|count| (1..=HISTORY_LIMIT_MAX).contains(count))
                    .ok_or_else(|| {
                        format!("`limit` is not a count from 1 to {HISTORY_LIMIT_MAX}: {value}")
                    })?;
            }
            "project" | "epic" | "q" | "after" => {}
            other => return Err(format!("unknown parameter `{other}`")),
        }
    }
    Ok(HistoryQuery { filter })
}

/// Whether the graph of the home holding the store at `db` draws the orchestrator; a config that does not load draws it, as
/// the dashboard draws everything else it can read.
pub(crate) fn orchestrator_view(db: &Path) -> Orchestrator {
    db.parent()
        .and_then(|root| crate::home::Home::at(Some(root.to_path_buf())).ok())
        .and_then(|home| home.load_config().ok())
        .map_or(Orchestrator::Drawn, |config| Orchestrator::of(&config))
}

fn kanban_answer(db: &Path, query: &KanbanQuery) -> Result<headwork_core::kanban::Kanban> {
    let store = Store::open_read_only(db)?;
    let home = db
        .parent()
        .and_then(|root| crate::home::Home::at(Some(root.to_path_buf())).ok());
    let config = home.as_ref().and_then(|home| home.load_config().ok());
    let (prices, waiting) = config.as_ref().zip(home.as_ref()).map_or_else(
        || (headwork_core::usage::UsageConfig::default(), Vec::new()),
        |(config, home)| {
            (
                config.usage.clone(),
                super::gate::waiting_tasks(home, &config.gates),
            )
        },
    );
    super::kanban::kanban(
        &store,
        &prices,
        &waiting,
        &headwork_core::kanban::Options {
            project: query.project.clone(),
            recent_days: query.recent_days,
        },
    )
}

fn history_answer(db: &Path, query: &HistoryQuery) -> Result<HistoryPage> {
    let store = Store::open_read_only(db)?;
    Ok(store.backlog_history(&query.filter)?)
}

fn backlog_query(query: &str) -> Result<BacklogQuery, String> {
    let mut found = BacklogQuery::default();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = decode(value).ok_or_else(|| format!("`{key}` does not decode"))?;
        match key {
            "status" | "state" => {
                let word = if value.is_empty() {
                    "open"
                } else {
                    value.as_str()
                };
                let read = if key == "status" {
                    super::backlog::statuses(word)
                } else {
                    super::backlog::old_state(word)
                };
                found.statuses = read.map_err(|_| {
                    format!(
                        "unknown {key} `{word}`: open, all, backlog, in_progress, blocked, done or cancelled"
                    )
                })?;
            }
            "project" if !value.is_empty() => found.project = Some(value),
            "owner" if !value.is_empty() => {
                found.owner = Some(
                    value
                        .parse()
                        .map_err(|_| format!("unknown owner `{value}`: user or agent"))?,
                );
            }
            "project" | "owner" => {}
            other => return Err(format!("unknown parameter `{other}`")),
        }
    }
    Ok(found)
}

/// What `/api/backlog` answers: the items, the ids of the open ones that wait on the user, and the store's date.
#[derive(Debug, Clone, Serialize)]
pub struct BacklogAnswer {
    /// The items asked for, in export order.
    pub items: Vec<BacklogItem>,
    /// The open items waiting on the user, by the digest's rule.
    pub waiting: Vec<i64>,
    /// The ids among the `backlog` items whose analysis was logged (the Backlog tab's `analyzed` badge and filter).
    pub analyzed: Vec<i64>,
    /// The ids among the `backlog` items a start accepts: analyzed, an epic's child or the user's own (the tab's Start).
    pub startable: Vec<i64>,
    /// The store's date, for the page's "not before" and "overdue" marks.
    pub today: String,
    /// Every epic with its colour, ranked among all epics as `/api/kanban` does, whatever statuses were asked for.
    pub epics: Vec<EpicTag>,
}

fn backlog_answer(db: &Path, query: &BacklogQuery) -> Result<BacklogAnswer> {
    let store = Store::open_read_only(db)?;
    let today = store.backlog_today()?;
    let open = store.backlog_items(&BacklogFilter {
        statuses: ItemStatus::OPEN.to_vec(),
        ..BacklogFilter::default()
    })?;
    let waiting = waiting_items(&open, &today);
    let items = store.backlog_items(&BacklogFilter {
        project: query.project.clone(),
        owner: query.owner,
        statuses: query.statuses.clone(),
        ..BacklogFilter::default()
    })?;
    let all = store.backlog_items(&BacklogFilter::default())?;
    let epics = epic_tags_of(&all);
    let mut analyzed = Vec::new();
    let mut startable = Vec::new();
    for item in items
        .iter()
        .filter(|item| item.draft.status == BacklogStatus::Backlog)
    {
        if store.analysis_logged(item.id)? {
            analyzed.push(item.id);
        }
        if store.item_analyzed(item.id)? {
            startable.push(item.id);
        }
    }
    Ok(BacklogAnswer {
        items,
        waiting,
        analyzed,
        startable,
        today: today.to_string(),
        epics,
    })
}

/// The most events one `/api/events` answer holds.
const EVENTS_MAX: u32 = 500;

fn events_query(query: &str) -> Result<(i64, u32), String> {
    let mut since = 0;
    let mut limit = EVENTS_MAX;
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match key {
            "since" => {
                since = value
                    .parse()
                    .map_err(|_| format!("`since` is not an event id: {value}"))?;
            }
            "limit" => {
                limit = value
                    .parse::<u32>()
                    .map_err(|_| format!("`limit` is not a count: {value}"))?
                    .clamp(1, EVENTS_MAX);
            }
            other => return Err(format!("unknown parameter `{other}`")),
        }
    }
    Ok((since, limit))
}

/// Percent-decodes a URL component (`+` is a space); none when it is not valid UTF-8 or an escape is broken.
#[must_use]
pub fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        match byte {
            b'%' => {
                let high = char::from(rest.next()?).to_digit(16)?;
                let low = char::from(rest.next()?).to_digit(16)?;
                bytes.push(u8::try_from(high * 16 + low).ok()?);
            }
            b'+' => bytes.push(b' '),
            other => bytes.push(other),
        }
    }
    String::from_utf8(bytes).ok()
}

/// A response: its status, media type, body and any headers beyond the security headers every answer carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The HTTP status.
    pub status: u16,
    /// The media type.
    pub content_type: &'static str,
    /// The body.
    pub body: Vec<u8>,
    /// Further headers, as `(field, value)`.
    pub headers: Vec<(&'static str, String)>,
}

/// The media type of an output's text on the `view` route: always plain text, never a type a browser runs.
pub const PLAIN_TEXT: &str = "text/plain; charset=utf-8";

const JSON: &str = "application/json; charset=utf-8";

impl Answer {
    fn json(status: u16, value: &impl Serialize) -> Self {
        let body = serde_json::to_vec(value)
            .unwrap_or_else(|_| b"{\"error\":\"the answer did not serialise\"}".to_vec());
        Self {
            status,
            content_type: JSON,
            body,
            headers: Vec::new(),
        }
    }

    fn error(status: u16, message: &str) -> Self {
        Self::json(status, &serde_json::json!({ "error": message }))
    }
}

/// A node with the edges that touch it and what the store knows about its task.
#[derive(Debug, Clone, Serialize)]
pub struct NodeDetails {
    /// The node, drawn now with every task.
    pub node: Node,
    /// The edges into and out of it.
    pub edges: Vec<Edge>,
    /// For a task, its state changes: `(at, from, to)`, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<(String, String, String)>,
    /// For a task, its newest recap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recap: Option<String>,
    /// For a task (its own), a session or a subagent, the tokens spent by type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spend: Option<headwork_core::usage::Tokens>,
    /// For a task, the backlog items it works on: `(id, status)`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<(i64, String)>,
}

/// The answer to a route, read from the store at `db` through a read-only connection.
#[must_use]
pub fn answer(db: &Path, route: &Route) -> Answer {
    match route {
        Route::Asset(asset) => Answer {
            status: 200,
            content_type: asset.content_type,
            body: asset.body.as_bytes().to_vec(),
            headers: Vec::new(),
        },
        Route::NotFound => Answer::error(404, "not found"),
        Route::MethodNotAllowed => Answer::error(405, "GET only, except a POST to a write route"),
        Route::Write(_) => Answer::error(405, "a write needs the server's write handler"),
        Route::BadHost => Answer::error(
            403,
            "the Host header must name this loopback server, or a tailnet name tailscale serve forwards from a tailnet user",
        ),
        Route::BadRequest(why) => Answer::error(400, why),
        Route::Graph(query) => match Store::open_read_only(db)
            .map_err(anyhow::Error::from)
            .and_then(|store| graph(&store, query, orchestrator_view(db)))
        {
            Ok(graph) => Answer::json(200, &graph),
            Err(error) => Answer::error(400, &format!("{error:#}")),
        },
        Route::Events { since, limit } => {
            match Store::open_read_only(db).and_then(|store| store.events_after(*since, *limit)) {
                Ok(events) => Answer::json(200, &events),
                Err(error) => Answer::error(500, &error.to_string()),
            }
        }
        Route::Range => match Store::open_read_only(db).and_then(|store| store.event_range()) {
            Ok(range) => Answer::json(200, &range),
            Err(error) => Answer::error(500, &error.to_string()),
        },
        Route::Gates => match db
            .parent()
            .map(|root| crate::home::Home::at(Some(root.to_path_buf())))
        {
            Some(Ok(home)) => Answer::json(200, &super::gate::status(&home)),
            Some(Err(error)) => Answer::error(500, &format!("{error:#}")),
            None => Answer::error(500, "the store has no home folder"),
        },
        Route::Machine => match super::dash_machine::machine(db) {
            Ok(view) => Answer::json(200, &view),
            Err(error) => Answer::error(500, &format!("{error:#}")),
        },
        Route::Backlog(query) => match backlog_answer(db, query) {
            Ok(reply) => Answer::json(200, &reply),
            Err(error) => Answer::error(500, &format!("{error:#}")),
        },
        Route::Kanban(query) => match kanban_answer(db, query) {
            Ok(board) => Answer::json(200, &board),
            Err(error) => Answer::error(500, &format!("{error:#}")),
        },
        Route::Analysis(id) => match super::dash_analysis::analysis(db, *id) {
            Ok(Some(reply)) => Answer::json(200, &reply),
            Ok(None) => Answer::error(404, "no such item"),
            Err(error) => Answer::error(500, &format!("{error:#}")),
        },
        Route::Item(id) => match item_answer(db, *id) {
            Ok(Some(view)) => Answer::json(200, &view),
            Ok(None) => Answer::error(404, "no such item"),
            Err(error) => Answer::error(500, &format!("{error:#}")),
        },
        Route::OutputFile { item, output } => output_file(db, *item, *output),
        Route::OutputView { item, output } => output_view(db, *item, *output),
        Route::History(query) => match history_answer(db, query) {
            Ok(page) => Answer::json(200, &page),
            Err(error) => Answer::error(500, &format!("{error:#}")),
        },
        Route::Stream => Answer::error(500, "the stream is served by its own thread"),
        Route::Node(id) => match node_details(db, id) {
            Ok(Some(details)) => Answer::json(200, &details),
            Ok(None) => Answer::error(404, "no such node"),
            Err(error) => Answer::error(500, &format!("{error:#}")),
        },
    }
}

/// The largest file the dashboard serves for an output, in bytes; the file is read whole.
pub const MAX_SERVED_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// Serves the file of a preview or render: only one whose path the store records for that item, only of a kind that points
/// at a file, and only a media type the dashboard knows (images and video, never anything that runs in a page). A file that
/// is gone is answered 404 with `{"missing": true}`, which the page shows as missing.
fn output_file(db: &Path, item: i64, output: i64) -> Answer {
    let store = match Store::open_read_only(db) {
        Ok(store) => store,
        Err(error) => return Answer::error(500, &error.to_string()),
    };
    let found = match store.item_file_output(item, output) {
        Ok(found) => found,
        Err(headwork_store::StoreError::UnknownOutput(_)) => {
            return Answer::error(404, "no such file output on this item");
        }
        Err(error) => return Answer::error(500, &error.to_string()),
    };
    let kind = found.kind.parse::<headwork_core::backlog::OutputKind>();
    let Some(path) = found
        .path
        .as_deref()
        .filter(|_| kind.is_ok_and(headwork_core::backlog::is_file_kind))
    else {
        return Answer::error(404, "no such file output on this item");
    };
    let Some(content_type) = headwork_core::backlog::media_type_of(path) else {
        return Answer::error(415, "only images and video are served");
    };
    let missing = || {
        Answer::json(
            404,
            &serde_json::json!({ "error": "missing", "missing": true }),
        )
    };
    let Ok(metadata) = std::fs::metadata(path).map(|metadata| (metadata.is_file(), metadata.len()))
    else {
        return missing();
    };
    match metadata {
        (false, _) => missing(),
        (true, size) if size > MAX_SERVED_FILE_BYTES => {
            Answer::error(413, "the file is too large to serve; open it from disk")
        }
        (true, _) => std::fs::read(path).map_or_else(
            |_| missing(),
            |body| Answer {
                status: 200,
                content_type,
                body,
                headers: Vec::new(),
            },
        ),
    }
}

/// Serves the text of a text output through [`super::output_view::view`]: the stored body, or its file inside the notes folders
/// when the body is blank, as plain text. `X-Headwork-Source` says `store` or `disk`; `X-Headwork-Disk` says how the file the
/// output names compares with the text (`none`, `same`, `changed`, `missing`, `unreadable`, `unknown`, `not-served`). A
/// missing file is answered 404 with `{"missing": true}`.
fn output_view(db: &Path, item: i64, output: i64) -> Answer {
    let store = match Store::open_read_only(db) {
        Ok(store) => store,
        Err(error) => return Answer::error(500, &error.to_string()),
    };
    let roots = match db
        .parent()
        .map(|root| crate::home::Home::at(Some(root.to_path_buf())))
    {
        Some(Ok(home)) => super::output_view::NotesRoots::of(&home),
        Some(Err(error)) => super::output_view::NotesRoots::Unknown(format!("{error:#}")),
        None => super::output_view::NotesRoots::Unknown("the store has no home folder".to_owned()),
    };
    match super::output_view::view(&store, &roots, item, output) {
        Ok(text) => Answer {
            status: 200,
            content_type: PLAIN_TEXT,
            body: text.body.into_bytes(),
            headers: vec![
                ("X-Headwork-Source", text.source.as_str().to_owned()),
                ("X-Headwork-Disk", text.disk.as_str().to_owned()),
            ],
        },
        Err(super::output_view::Refusal::Missing) => Answer::json(
            404,
            &serde_json::json!({ "error": "missing", "missing": true }),
        ),
        Err(refusal) => Answer::error(refusal.status(), &refusal.message()),
    }
}

fn item_answer(db: &Path, id: i64) -> Result<Option<headwork_store::ItemView>> {
    let store = Store::open_read_only(db)?;
    match store.item_view(id) {
        Ok(mut view) => {
            super::outputs::mark_missing(&mut view.outputs);
            super::dep_view::annotate(&store, &mut view)?;
            super::review_reopen::annotate(&store, &mut view.reviews)?;
            Ok(Some(view))
        }
        Err(headwork_store::StoreError::UnknownBacklogItem(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn node_details(db: &Path, id: &str) -> Result<Option<NodeDetails>> {
    let store = Store::open_read_only(db)?;
    let view = graph(
        &store,
        &GraphQuery {
            at: None,
            which: Which::All,
        },
        orchestrator_view(db),
    )?;
    let Some(node) = view.node(id).cloned() else {
        return Ok(None);
    };
    let edges = view
        .edges
        .iter()
        .filter(|edge| edge.source == id || edge.target == id)
        .cloned()
        .collect();
    let task = id
        .strip_prefix("task:")
        .and_then(|task| task.parse::<i64>().ok())
        .filter(|task| task_node(*task) == id);
    let (history, recap) = match task {
        Some(task) => {
            let facts = store.graph_facts()?;
            let history = facts
                .transitions
                .iter()
                .filter(|change| change.key == task)
                .map(|change| {
                    let from = change
                        .from
                        .map_or_else(String::new, |from| from.as_str().to_owned());
                    (change.at.clone(), from, change.to.as_str().to_owned())
                })
                .collect();
            let recap = store.latest_recap(TaskId(task))?.map(|recap| recap.body);
            (history, recap)
        }
        None => (Vec::new(), None),
    };
    let whose = match node.shape {
        Shape::Lead(_) | Shape::Worker(_) | Shape::Part(_) => task.map(SpendOf::Task),
        Shape::Subagent(_) => id.strip_prefix("agent:").map(SpendOf::Agent),
        Shape::User
        | Shape::Orchestrator(_)
        | Shape::Helper
        | Shape::Review(_)
        | Shape::ReviewNode(_)
        | Shape::Job(_)
        | Shape::Pr(_)
        | Shape::Ask(_)
        | Shape::Item(_)
        | Shape::Epic(_)
        | Shape::External => None,
    };
    let spend = whose.map(|whose| store.spend_of(whose)).transpose()?;
    let items = match task {
        Some(task) => store
            .backlog_items_of_task(TaskId(task))?
            .into_iter()
            .map(|item| (item.id, item.draft.status.kind().to_string()))
            .collect(),
        None => Vec::new(),
    };
    Ok(Some(NodeDetails {
        node,
        edges,
        history,
        recap,
        spend,
        items,
    }))
}

/// The installed program beside the one running: a hot-reload install moves the running copy aside and puts the new
/// build under the usual name in the same folder.
fn installed_beside(running: &Path) -> Option<PathBuf> {
    running
        .parent()
        .map(|dir| dir.join(crate::ops::install::program_name()))
}

/// Whether the installed build differs from the one the server started with; an unreadable file counts as unchanged.
#[must_use]
pub fn build_changed(started: Option<Stamp>, now: Option<Stamp>) -> bool {
    matches!((started, now), (Some(started), Some(now)) if started != now)
}

fn build_stamp(installed: Option<&Path>) -> Option<Stamp> {
    installed.and_then(|path| Stamp::of(path).ok())
}

fn watch_build(installed: PathBuf, started: Option<Stamp>, port: u16, writes: Arc<Writes>) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(BUILD_POLL);
            if !build_changed(started, build_stamp(Some(&installed))) {
                continue;
            }
            let mut command = std::process::Command::new(&installed);
            command
                .args(server_args(
                    port,
                    ServerStart {
                        takeover: true,
                        open: false,
                    },
                ))
                .env(crate::home::HOME_VAR, writes.home());
            dash_write::restart_when_idle(
                &writes,
                || headwork_adapters::proc::spawn_detached(&mut command).is_ok(),
                || std::process::exit(0),
            );
        }
    });
}

/// Keeps the server on the token saved for `port`: adopts a rotated one and saves its own again when the file is lost
/// ([`Writes::follow_saved`]). Each adoption and restore, the first failure of a run of failures and the recovery from it
/// go to the dashboard's log ([`dash_write::log_note`]), since a server headwork starts has no console; a failure is
/// retried at the next poll. `failing` says whether the follow at startup failed, so that failure is not noted twice.
fn watch_token(port: u16, writes: Arc<Writes>, mut failing: bool) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(TOKEN_POLL);
            let followed = writes.follow_saved(port);
            if let Some(note) = token_note(port, &followed, failing) {
                dash_write::log_note(writes.home(), port, &note);
            }
            failing = followed.is_err();
        }
    });
}

/// The line the token watcher writes for one poll's outcome, when it is worth one: never the token itself.
#[must_use]
pub fn token_note(
    port: u16,
    followed: &Result<dash_write::Followed>,
    failing: bool,
) -> Option<String> {
    use dash_write::Followed;
    match followed {
        Ok(Followed::Adopted) => Some(format!(
            "headwork dash: port {port} took the rotated token from its file; pages with the old one are read only"
        )),
        Ok(Followed::Restored) => Some(format!(
            "headwork dash: port {port}'s token file was missing or held no token; saved the token again"
        )),
        Ok(Followed::Same) if failing => Some(format!(
            "headwork dash: port {port}'s token file can be followed again"
        )),
        Err(error) if !failing => Some(format!(
            "headwork dash: cannot follow port {port}'s token file, retrying every {}s: {error:#}",
            TOKEN_POLL.as_secs()
        )),
        Ok(Followed::Same | Followed::NoHome) | Err(_) => None,
    }
}

/// Where and how `dash` listens.
#[derive(Debug, Clone)]
pub struct DashOptions {
    /// The address to bind: loopback only.
    pub bind: IpAddr,
    /// The port.
    pub port: u16,
    /// The store file.
    pub db: PathBuf,
    /// Whether this server replaces one an update outdated: it keeps trying to bind the port for a while.
    pub takeover: bool,
    /// Whether to open the page, with this server's token, once the port is bound and the token saved.
    pub open: bool,
    /// The token and the home folder the writes open.
    pub writes: Writes,
}

fn bind(address: SocketAddr, takeover: bool) -> Result<tiny_http::Server> {
    let deadline = std::time::Instant::now() + TAKEOVER_WAIT;
    loop {
        match tiny_http::Server::http(address) {
            Ok(server) => return Ok(server),
            Err(error) if !takeover || std::time::Instant::now() >= deadline => {
                return Err(anyhow!("listening on {address}: {error}"));
            }
            Err(_) => std::thread::sleep(TAKEOVER_STEP),
        }
    }
}

/// The page's address, the token in its fragment.
#[must_use]
pub fn url(options: &DashOptions) -> String {
    dash_write::page_url(options.port, &options.writes.token())
}

/// Serves the page until the process ends, writing its address to `out` first.
///
/// It binds the port, follows the token file for `headwork dash --open`, `--tailnet` and the next start (adopting a token
/// saved there since the caller read it, saving its own when none is), keeps following that file
/// ([`Writes::follow_saved`](dash_write::Writes::follow_saved), every [`TOKEN_POLL`]), then, with `open`, opens its page with its own token
/// (writable even when the save failed, since this server holds the token).
///
/// # Errors
///
/// Fails when the address is not loopback, the store does not open read-only, or the port cannot be bound.
pub fn serve(options: &DashOptions, out: &mut impl Write) -> Result<()> {
    if !options.bind.is_loopback() {
        bail!(
            "headwork dash serves on loopback only; {} is not",
            options.bind
        );
    }
    drop(
        Store::open_read_only(&options.db)
            .with_context(|| format!("opening {} read only", options.db.display()))?,
    );
    let address = SocketAddr::new(options.bind, options.port);
    let server = Arc::new(bind(address, options.takeover)?);
    let running = std::env::current_exe().ok();
    let installed = running.as_deref().and_then(installed_beside);
    let started = build_stamp(installed.as_deref());
    let build = started.map_or_else(|| "unknown".to_owned(), |stamp| stamp.to_string());
    let writes = Arc::new(options.writes.clone());
    let saved = writes.follow_saved(options.port);
    watch_token(options.port, Arc::clone(&writes), saved.is_err());
    let sandbox = crate::home::Home::at(Some(options.writes.home().to_path_buf()))
        .is_ok_and(|home| home.is_sandbox());
    if let Some(installed) = installed.filter(|_| !sandbox) {
        watch_build(installed, started, options.port, Arc::clone(&writes));
    }
    let mut line = String::new();
    let _ = write!(
        line,
        "headwork dash: {} (backlog writes need this address's token; Ctrl+C stops it)",
        url(options)
    );
    if let Err(error) = &saved {
        let note = format!(
            "headwork dash: cannot follow port {}'s token file, so `headwork dash --open` and `--tailnet` may not find this \
             server's token; retrying every {}s: {error:#}",
            options.port,
            TOKEN_POLL.as_secs()
        );
        dash_write::log_note(options.writes.home(), options.port, &note);
        let _ = write!(line, "\n{note}");
    }
    writeln!(out, "{line}")?;
    out.flush()?;
    if options.open {
        open_in_browser(&url(options));
    }
    let streams = Arc::new(AtomicUsize::new(0));
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let server = Arc::clone(&server);
            let db = options.db.clone();
            let port = options.port;
            let streams = Arc::clone(&streams);
            let build = build.clone();
            let writes = Arc::clone(&writes);
            std::thread::spawn(move || {
                for request in server.incoming_requests() {
                    handle(request, &db, port, &streams, &build, &writes);
                }
            })
        })
        .collect();
    for worker in workers {
        worker
            .join()
            .map_err(|_| anyhow!("a dash worker stopped"))?;
    }
    Ok(())
}

/// The response for an answer: its status and body, the security headers, then the answer's own headers.
fn response_of(reply: Answer) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    let mut response = tiny_http::Response::from_data(reply.body).with_status_code(reply.status);
    for header in security_headers(reply.content_type) {
        response.add_header(header);
    }
    for (field, value) in &reply.headers {
        if let Ok(header) = tiny_http::Header::from_bytes(field.as_bytes(), value.as_bytes()) {
            response.add_header(header);
        }
    }
    response
}

fn security_headers(content_type: &str) -> Vec<tiny_http::Header> {
    [
        ("Content-Type", content_type),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("Referrer-Policy", "no-referrer"),
        (
            "Content-Security-Policy",
            "default-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'",
        ),
    ]
    .into_iter()
    .filter_map(|(field, value)| {
        tiny_http::Header::from_bytes(field.as_bytes(), value.as_bytes()).ok()
    })
    .collect()
}

/// A live stream's body: a `change` line now and whenever the event log grows, a keep-alive comment line when it is
/// quiet; it ends when the store cannot be read or the page goes away.
struct ChangeStream {
    build: String,
    db: PathBuf,
    last: Option<i64>,
    quiet: u32,
    pending: Vec<u8>,
    streams: Arc<AtomicUsize>,
}

impl ChangeStream {
    fn next_lines(&mut self) -> std::io::Result<()> {
        loop {
            let newest = Store::open_read_only(&self.db)
                .and_then(|store| store.last_event_id())
                .map_err(std::io::Error::other)?;
            if self.last != Some(newest) {
                let hello = if self.last.is_none() {
                    format!("event: build\ndata: {}\n\n", self.build)
                } else {
                    String::new()
                };
                self.last = Some(newest);
                self.quiet = 0;
                self.pending = format!("{hello}event: change\ndata: {newest}\n\n").into_bytes();
                return Ok(());
            }
            self.quiet += 1;
            if self.quiet >= STREAM_PINGS_EVERY {
                self.quiet = 0;
                self.pending = b": ping\n\n".to_vec();
                return Ok(());
            }
            std::thread::sleep(STREAM_POLL);
        }
    }
}

impl ChangeStream {
    /// The next lines to send: at once the first time, then when the log grows or a keep-alive is due.
    fn next_chunk(&mut self) -> std::io::Result<Vec<u8>> {
        self.next_lines()?;
        Ok(std::mem::take(&mut self.pending))
    }
}

impl Drop for ChangeStream {
    fn drop(&mut self) {
        self.streams.fetch_sub(1, Ordering::SeqCst);
    }
}

fn open_stream(request: tiny_http::Request, db: &Path, streams: &Arc<AtomicUsize>, build: &str) {
    if streams.fetch_add(1, Ordering::SeqCst) >= STREAMS_MAX {
        streams.fetch_sub(1, Ordering::SeqCst);
        let reply = Answer::error(503, "too many live views are open");
        let response = response_of(reply);
        drop(request.respond(response));
        return;
    }
    let body = ChangeStream {
        build: build.to_owned(),
        db: db.to_path_buf(),
        last: None,
        quiet: 0,
        pending: Vec::new(),
        streams: Arc::clone(streams),
    };
    std::thread::spawn(move || {
        let mut body = body;
        let mut socket = request.into_writer();
        let mut head = String::from("HTTP/1.1 200 OK\r\nConnection: close\r\n");
        for header in security_headers("text/event-stream") {
            let _ = write!(head, "{}: {}\r\n", header.field, header.value);
        }
        head.push_str("\r\n");
        if socket
            .write_all(head.as_bytes())
            .and_then(|()| socket.flush())
            .is_err()
        {
            return;
        }
        while let Ok(chunk) = body.next_chunk() {
            if socket
                .write_all(&chunk)
                .and_then(|()| socket.flush())
                .is_err()
            {
                return;
            }
        }
    });
}

/// The owned values of a request's [`Arrival`] headers.
struct ArrivalHeaders {
    host: Option<String>,
    login: Option<String>,
}

impl ArrivalHeaders {
    fn of(request: &impl Exchange) -> Self {
        Self {
            host: request.header("Host"),
            login: request.header(TAILSCALE_LOGIN),
        }
    }

    fn arrival(&self) -> Arrival<'_> {
        Arrival {
            host: self.host.as_deref(),
            login: self.login.as_deref(),
        }
    }
}

/// What a routed request gives the server: its headers, its body, and the one response it gets.
trait Exchange {
    /// A header's value.
    fn header(&self, field: &'static str) -> Option<String>;
    /// The body.
    fn body(&mut self) -> &mut dyn std::io::Read;
    /// Sends the answer, with the security headers.
    fn respond(self, reply: Answer);
}

impl Exchange for tiny_http::Request {
    fn header(&self, field: &'static str) -> Option<String> {
        self.headers()
            .iter()
            .find(|header| header.field.equiv(field))
            .map(|header| header.value.as_str().to_owned())
    }

    fn body(&mut self) -> &mut dyn std::io::Read {
        self.as_reader()
    }

    fn respond(self, reply: Answer) {
        let response = response_of(reply);
        drop(Self::respond(self, response));
    }
}

fn handle(
    request: tiny_http::Request,
    db: &Path,
    port: u16,
    streams: &Arc<AtomicUsize>,
    build: &str,
    writes: &Writes,
) {
    let headers = ArrivalHeaders::of(&request);
    let arrival = headers.arrival();
    let reached = reach(&arrival, port);
    let found = route_reached(request.method().as_str(), request.url(), reached);
    if found == Route::Stream {
        open_stream(request, db, streams, build);
        return;
    }
    let tailnet = match reached {
        Some(Reach::Tailnet(host)) => Some(host),
        Some(Reach::Loopback) | None => None,
    };
    dispatch(request, &found, tailnet, db, port, writes);
}

/// Answers a routed request other than the live stream: a write through [`Writes::answer_held`], whose response is sent
/// before its write lock is released ([`dash_write::HeldAnswer::respond`]), anything else through [`answer`]. `tailnet` is
/// the tailnet name the request came through ([`Reach::Tailnet`]), from the one [`reach`] that routed it.
fn dispatch(
    mut request: impl Exchange,
    found: &Route,
    tailnet: Option<&str>,
    db: &Path,
    port: u16,
    writes: &Writes,
) {
    let Route::Write(path) = *found else {
        request.respond(answer(db, found));
        return;
    };
    let origin = request.header("Origin");
    let fetch_site = request.header("Sec-Fetch-Site");
    let content_type = request.header("Content-Type");
    let token = request.header(dash_write::TOKEN_HEADER);
    let headers = WriteHeaders {
        origin: origin.as_deref(),
        fetch_site: fetch_site.as_deref(),
        content_type: content_type.as_deref(),
        token: token.as_deref(),
        tailnet,
    };
    let held = writes.answer_held(path, &headers, port, request.body());
    held.respond(|written| request.respond(Answer::json(written.status, &written.body)));
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;
    use crate::ops::dash_write::Token;
    use crate::ops::slashed;

    #[test]
    fn the_graph_route_leaves_the_orchestrator_out_when_the_home_switches_it_off() {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::home::Home::at(Some(dir.path().join("home"))).unwrap();
        let mut store = home.open_store().unwrap();
        store
            .record_session(
                &headwork_store::NewSession {
                    id: "o-1".to_owned(),
                    task_id: None,
                    role: headwork_core::Role::Orchestrator,
                    rc_name: "orchestrator".to_owned(),
                    host: "wmux".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                headwork_core::Actor::User,
            )
            .unwrap();
        drop(store);
        let db = home.store_path();
        let drawn = |db: &Path| -> bool {
            let reply = answer(db, &Route::Graph(GraphQuery::default()));
            assert_eq!(
                reply.status,
                200,
                "{}",
                String::from_utf8_lossy(&reply.body)
            );
            let graph: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
            graph["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|node| node["id"] == "orchestrator")
        };
        assert_eq!(
            orchestrator_view(&db),
            Orchestrator::Drawn,
            "no config: drawn"
        );
        assert!(drawn(&db), "drawn with no config");
        std::fs::write(
            home.root().join("config.toml"),
            "[machine]
host = \"wmux\"

[orchestrator]
enabled = false
",
        )
        .unwrap();
        assert_eq!(
            orchestrator_view(&db),
            Orchestrator::Off,
            "the home's config"
        );
        assert!(!drawn(&db), "left out while off");
    }

    #[test]
    fn the_token_watcher_notes_adoptions_restores_and_the_first_failure_but_never_the_token() {
        use crate::ops::dash_write::Followed;
        let failure: Result<Followed> = Err(anyhow!("access denied"));
        assert!(
            token_note(8740, &Ok(Followed::Same), false).is_none(),
            "quiet when nothing changed"
        );
        assert!(
            token_note(8740, &Ok(Followed::NoHome), false).is_none(),
            "quiet without a home"
        );
        assert!(
            token_note(8740, &Ok(Followed::Adopted), false)
                .unwrap()
                .contains("rotated"),
            "adopted"
        );
        assert!(
            token_note(8740, &Ok(Followed::Restored), true)
                .unwrap()
                .contains("saved the token again"),
            "restored"
        );
        assert!(
            token_note(8740, &failure, false)
                .unwrap()
                .contains("access denied"),
            "the first failure"
        );
        assert!(
            token_note(8740, &failure, true).is_none(),
            "not every repeat"
        );
        assert!(
            token_note(8740, &Ok(Followed::Same), true)
                .unwrap()
                .contains("again"),
            "the recovery"
        );
        assert!(
            token_note(8740, &Ok(Followed::NoHome), true).is_none(),
            "a vanished home is no recovery"
        );
    }

    #[test]
    fn the_server_args_carry_the_port_and_only_the_flags_asked_for() {
        let replaced = server_args(
            8740,
            ServerStart {
                takeover: true,
                open: false,
            },
        );
        assert_eq!(replaced, ["dash", "--port", "8740", "--takeover"]);
        assert_eq!(
            server_args(8740, ServerStart::default()),
            ["dash", "--port", "8740"]
        );
        let opened = ServerStart {
            open: true,
            ..ServerStart::default()
        };
        assert_eq!(
            server_args(8741, opened),
            ["dash", "--port", "8741", "--open"]
        );
    }

    #[test]
    fn ensure_starts_a_server_that_opens_its_own_page_and_never_takes_over() {
        for open in [false, true] {
            let config = headwork_core::config::DashConfig {
                enabled: true,
                open,
                port: 8742,
            };
            let args = ensure_args(&config);
            assert_eq!(
                args.iter().any(|arg| arg == "--open"),
                open,
                "open {open}: {args:?}"
            );
            assert!(
                !args
                    .iter()
                    .any(|arg| arg == "--keep-token" || arg == "--takeover"),
                "{args:?}"
            );
            assert_eq!(
                args.get(..3),
                Some(&["dash", "--port", "8742"].map(str::to_owned)[..]),
                "{args:?}"
            );
        }
    }

    #[test]
    fn a_bound_port_is_serving_and_a_free_one_is_not() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(is_serving(port), "bound port");
        drop(listener);
        assert!(!is_serving(port), "released port");
    }

    #[test]
    fn a_disabled_dash_is_never_started() {
        let home = crate::home::Home::at(Some(std::env::temp_dir())).unwrap();
        let config = headwork_core::config::DashConfig {
            enabled: false,
            open: true,
            port: 1,
        };
        assert!(!ensure(&config, &home, Path::new("headwork")), "disabled");
    }

    const PORT: u16 = 8740;
    const HOST: Option<&str> = Some("127.0.0.1:8740");

    #[test]
    fn routes_take_the_page_the_api_and_refuse_the_rest() {
        let table: [(&str, &str, Option<&str>, Route); 9] = [
            ("GET", "/", HOST, Route::Asset(&ASSETS[0])),
            (
                "GET",
                "/app.js?v=1",
                Some("localhost:8740"),
                Route::Asset(&ASSETS[1]),
            ),
            (
                "GET",
                "/api/graph",
                HOST,
                Route::Graph(GraphQuery::default()),
            ),
            (
                "GET",
                "/api/graph?scope=task%3Aheadwork-lead&at=2026-11-23",
                HOST,
                Route::Graph(GraphQuery {
                    at: Some("2026-11-23".to_owned()),
                    which: Which::Task("headwork-lead".to_owned()),
                }),
            ),
            (
                "GET",
                "/api/node/task%3A12",
                HOST,
                Route::Node("task:12".to_owned()),
            ),
            ("GET", "/etc/passwd", HOST, Route::NotFound),
            ("POST", "/api/graph", HOST, Route::MethodNotAllowed),
            ("GET", "/", Some("evil.example:8740"), Route::BadHost),
            ("GET", "/", None, Route::BadHost),
        ];
        for (method, url, host, expected) in table {
            assert_eq!(
                route(method, url, host, PORT),
                expected,
                "{method} {url} {host:?}"
            );
        }
        assert!(
            matches!(
                route("GET", "/api/graph?scope=nope", HOST, PORT),
                Route::BadRequest(_)
            ),
            "bad scope"
        );
        assert!(
            matches!(
                route("GET", "/api/graph?x=1", HOST, PORT),
                Route::BadRequest(_)
            ),
            "unknown parameter"
        );
        assert!(
            matches!(
                route("GET", "/api/node/%zz", HOST, PORT),
                Route::BadRequest(_)
            ),
            "broken escape"
        );
        assert_eq!(
            route("GET", "/", Some("127.0.0.1:9999"), PORT),
            Route::BadHost,
            "another port"
        );
    }

    #[test]
    fn decode_reads_percent_escapes_and_refuses_broken_ones() {
        let table = [
            ("task%3A12", Some("task:12")),
            ("a+b", Some("a b")),
            ("%C5%BE", Some("ž")),
            ("external%3A00ff", Some("external:00ff")),
            ("%", None),
            ("%4", None),
            ("%FF", None),
        ];
        for (text, decoded) in table {
            assert_eq!(decode(text).as_deref(), decoded, "{text}");
        }
    }

    #[test]
    fn the_page_writes_agent_text_only_as_text_and_encodes_every_id_it_fetches() {
        let app = ASSETS
            .iter()
            .find(|asset| asset.path == "/app.js")
            .unwrap()
            .body;
        for banned in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
        ] {
            assert!(!app.contains(banned), "app.js uses {banned}");
        }
        let built = |text: &str| text.contains('+');
        for (at, _) in app.match_indices("fetch(") {
            let rest = app.get(at + "fetch(".len()..).unwrap_or_default();
            let argument = rest.split([',', ')']).next().unwrap_or_default();
            assert!(
                !built(argument) || argument.contains("encodeURIComponent"),
                "a fetch builds its path without encoding: {argument}"
            );
        }
        let graph_url = app
            .split("function graphUrl()")
            .nth(1)
            .and_then(|rest| rest.split("\n  }").next())
            .unwrap();
        for line in graph_url.lines().filter(|line| built(line)) {
            assert!(
                line.contains("encodeURIComponent"),
                "graphUrl adds to the path without encoding: {line}"
            );
        }
        let page = ASSETS[0].body;
        assert!(
            !page.contains("http://") && !page.contains("https://"),
            "no external requests"
        );
    }

    #[test]
    fn answers_carry_status_and_type_without_touching_a_store() {
        let none = Path::new("no-such.db");
        assert_eq!(answer(none, &Route::NotFound).status, 404, "not found");
        assert_eq!(answer(none, &Route::BadHost).status, 403, "bad host");
        assert_eq!(
            answer(none, &Route::MethodNotAllowed).status,
            405,
            "read only"
        );
        let page = answer(none, &Route::Asset(&ASSETS[0]));
        assert_eq!(
            (page.status, page.content_type),
            (200, "text/html; charset=utf-8"),
            "the page"
        );
        let failed = answer(none, &Route::Graph(GraphQuery::default()));
        assert_eq!(
            (failed.status, failed.content_type),
            (400, JSON),
            "a store that does not open"
        );
    }

    #[test]
    fn only_lowercase_machine_and_tailnet_names_under_ts_net_are_tailnet_hosts() {
        for (host, expected) in [
            ("pc.tail1234.ts.net", true),
            ("my-pc.tail-scale.ts.net", true),
            ("pc.tail1234.ts.net:8443", true),
            ("tail1234.ts.net", false),
            ("ts.net", false),
            ("PC.tail1234.ts.net", false),
            ("pc.tail1234.ts.net:", false),
            ("pc.tail1234.ts.net:65535", true),
            ("pc.tail1234.ts.net:65536", false),
            ("pc.tail1234.ts.net:99999", false),
            ("pc.tail1234.ts.net:844301", false),
            ("pc.tail1234.ts.net:0", false),
            ("pc.tail1234.ts.net:443", false),
            ("pc.tail1234.ts.net:+8443", false),
            ("pc.tail1234.ts.net:x", false),
            ("-pc.tail1234.ts.net", false),
            ("pc..ts.net", false),
            ("pc.tail1234.ts.net.evil.example", false),
            ("pc.tail1234.ts.network", false),
            ("pc_1.tail1234.ts.net", false),
            ("100.64.0.1", false),
            ("127.0.0.1:8740", false),
        ] {
            assert_eq!(is_tailnet_host(host), expected, "{host}");
        }
    }

    #[test]
    fn a_request_reaches_by_loopback_or_by_a_tailnet_name_with_the_login() {
        let name = "pc.tail1234.ts.net";
        let login = Some("user@example.com");
        let arrival = |host, login| Arrival { host, login };
        let table = [
            (arrival(Some("127.0.0.1:8740"), None), Some(Reach::Loopback)),
            (
                arrival(Some("localhost:8740"), login),
                Some(Reach::Loopback),
            ),
            (arrival(Some(name), login), Some(Reach::Tailnet(name))),
            (
                arrival(Some("pc.tail1234.ts.net:8443"), login),
                Some(Reach::Tailnet("pc.tail1234.ts.net:8443")),
            ),
            (arrival(Some(name), None), None),
            (arrival(Some(name), Some("  ")), None),
            (arrival(Some("PC.tail1234.ts.net"), login), None),
            (arrival(Some("pc.evil.example"), login), None),
            (arrival(Some("127.0.0.1:9999"), login), None),
            (arrival(None, login), None),
        ];
        for (arrival, expected) in table {
            assert_eq!(reach(&arrival, PORT), expected, "{arrival:?}");
        }
        assert_eq!(route_reached("GET", "/", None), Route::BadHost, "unreached");
        assert_eq!(
            route_reached("GET", "/api/backlog", Some(Reach::Tailnet(name))),
            route("GET", "/api/backlog", HOST, PORT),
            "a tailnet request routes as a loopback one"
        );
    }

    #[test]
    fn serve_refuses_an_address_off_loopback() {
        let options = DashOptions {
            bind: "0.0.0.0".parse().unwrap(),
            port: 0,
            db: PathBuf::from("x.db"),
            takeover: false,
            open: false,
            writes: Writes::new(Token::random(), PathBuf::from("home")),
        };
        let error = serve(&options, &mut Vec::new()).unwrap_err().to_string();
        assert!(error.contains("loopback only"), "{error}");
    }

    struct Probe<'a> {
        headers: Vec<(&'static str, String)>,
        body: std::io::Cursor<Vec<u8>>,
        writes: &'a Writes,
        seen: &'a std::cell::Cell<Option<(u16, bool)>>,
    }

    impl Exchange for Probe<'_> {
        fn header(&self, field: &'static str) -> Option<String> {
            self.headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(field))
                .map(|(_, value)| value.clone())
        }

        fn body(&mut self) -> &mut dyn std::io::Read {
            &mut self.body
        }

        fn respond(self, reply: Answer) {
            self.seen.set(Some((reply.status, self.writes.busy())));
        }
    }

    #[test]
    fn a_dispatched_write_is_answered_while_its_lock_is_held_and_a_refusal_without_it() {
        let dir = tempfile::tempdir().unwrap();
        let writes = Writes::new(Token::random(), dir.path().to_path_buf());
        let seen = std::cell::Cell::new(None);
        let probe = |token: Option<String>| Probe {
            headers: [
                Some(("Origin", "http://127.0.0.1:8740".to_owned())),
                Some(("Content-Type", "application/json".to_owned())),
                token.map(|token| (dash_write::TOKEN_HEADER, token)),
            ]
            .into_iter()
            .flatten()
            .collect(),
            body: std::io::Cursor::new(br#"{"project":"demo","text":"x"}"#.to_vec()),
            writes: &writes,
            seen: &seen,
        };
        let found = route("POST", "/api/items", Some("127.0.0.1:8740"), 8740);
        dispatch(
            probe(Some(writes.token().hex())),
            &found,
            None,
            Path::new("x.db"),
            8740,
            &writes,
        );
        assert_eq!(
            seen.take(),
            Some((500, true)),
            "admitted (an empty home has no config): answered while the write lock is held"
        );
        assert!(!writes.busy(), "released after the response");
        dispatch(probe(None), &found, None, Path::new("x.db"), 8740, &writes);
        assert_eq!(
            seen.take(),
            Some((403, false)),
            "a refusal never takes the lock"
        );
    }

    #[test]
    fn a_dispatched_tailnet_write_needs_the_tailnet_origin() {
        let dir = tempfile::tempdir().unwrap();
        let writes = Writes::new(Token::random(), dir.path().to_path_buf());
        let seen = std::cell::Cell::new(None);
        let probe = |origin: &str| Probe {
            headers: vec![
                ("Host", "pc.tail1234.ts.net".to_owned()),
                (TAILSCALE_LOGIN, "user@example.com".to_owned()),
                ("Origin", origin.to_owned()),
                ("Content-Type", "application/json".to_owned()),
                (dash_write::TOKEN_HEADER, writes.token().hex()),
            ],
            body: std::io::Cursor::new(br#"{"project":"demo","text":"x"}"#.to_vec()),
            writes: &writes,
            seen: &seen,
        };
        let found = Route::Write(WritePath::of("/api/items").unwrap());
        dispatch(
            probe("https://pc.tail1234.ts.net"),
            &found,
            Some("pc.tail1234.ts.net"),
            Path::new("x.db"),
            8740,
            &writes,
        );
        assert_eq!(
            seen.take(),
            Some((500, true)),
            "admitted: an empty home has no config"
        );
        dispatch(
            probe("http://127.0.0.1:8740"),
            &found,
            Some("pc.tail1234.ts.net"),
            Path::new("x.db"),
            8740,
            &writes,
        );
        assert_eq!(
            seen.take(),
            Some((403, false)),
            "a loopback origin through the tailnet"
        );
    }

    #[test]
    fn the_token_script_is_served_and_loaded_before_every_other_script() {
        let page = ASSETS.iter().find(|asset| asset.path == "/").unwrap().body;
        let token = page.find("<script src=\"/token.js\">").unwrap();
        let first_other = page.find("<script src=\"/vendor/").unwrap();
        assert!(
            token < first_other,
            "token.js runs first, before kanban.js reads the fragment"
        );
        let script = ASSETS
            .iter()
            .find(|asset| asset.path == "/token.js")
            .unwrap();
        assert!(script.content_type.starts_with("text/javascript"), "script");
        for needed in [
            "sessionStorage",
            "history.replaceState",
            "X-Headwork-Token",
            "credentials: \"omit\"",
        ] {
            assert!(script.body.contains(needed), "{needed}");
        }
        assert!(
            !script.body.contains("localStorage"),
            "the token never outlives the tab"
        );
    }

    #[test]
    fn writes_route_only_by_post_to_their_paths_behind_the_host_check() {
        let host = Some("127.0.0.1:8740");
        assert_eq!(
            route("POST", "/api/items", host, 8740),
            Route::Write(WritePath::Add),
            "add"
        );
        assert_eq!(
            route("POST", "/api/items/4/later", host, 8740),
            Route::Write(WritePath::Item {
                id: 4,
                verb: dash_write::ItemVerb::Later
            }),
            "later"
        );
        for (method, url, host) in [
            ("GET", "/api/items/4/start", host),
            ("PUT", "/api/items", host),
            ("OPTIONS", "/api/items", host),
            ("POST", "/api/items?x=1", host),
            ("POST", "/api/node/x", host),
        ] {
            assert!(
                matches!(
                    route(method, url, host, 8740),
                    Route::MethodNotAllowed | Route::NotFound
                ),
                "{method} {url}"
            );
        }
        assert_eq!(
            route("POST", "/api/items", Some("evil.example:8740"), 8740),
            Route::BadHost,
            "DNS rebinding"
        );
        assert_eq!(
            route("POST", "/api/items", None, 8740),
            Route::BadHost,
            "no host"
        );
    }

    #[test]
    fn read_and_unread_are_post_only_on_loopback_and_tailnet_hosts() {
        for (word, verb) in [
            ("read", dash_write::ItemVerb::Read),
            ("unread", dash_write::ItemVerb::Unread),
        ] {
            let url = format!("/api/items/4/{word}");
            let expected = Route::Write(WritePath::Item { id: 4, verb });
            assert_eq!(
                route("POST", &url, HOST, 8740),
                expected,
                "{word} on loopback"
            );
            assert_eq!(
                route_reached("POST", &url, Some(Reach::Tailnet("pc.tail1234.ts.net"))),
                expected,
                "{word} on the tailnet"
            );
            for method in ["GET", "PUT", "DELETE"] {
                assert!(
                    matches!(
                        route(method, &url, HOST, 8740),
                        Route::MethodNotAllowed | Route::NotFound
                    ),
                    "{method} {url}"
                );
            }
            assert_eq!(
                route("POST", &url, Some("evil.example:8740"), 8740),
                Route::BadHost,
                "{word} with a foreign host"
            );
        }
    }

    #[test]
    fn the_crossing_reducer_is_served_as_script_and_loaded_before_the_page_script() {
        let asset = ASSETS
            .iter()
            .find(|asset| asset.path == "/untangle.js")
            .unwrap();
        assert!(
            asset.content_type.starts_with("text/javascript"),
            "script type"
        );
        let page = ASSETS[0].body;
        let tool = page.find("/untangle.js").unwrap();
        let app = page.find("/app.js").unwrap();
        assert!(tool < app, "untangle.js loads before app.js");
    }

    #[test]
    fn done_items_are_hidden_on_first_load() {
        let page = ASSETS[0].body;
        assert!(
            page.contains(r#"id="hide-done" checked"#),
            "the hide done box starts checked"
        );
    }

    #[test]
    fn vendored_files_match_their_checksums() {
        use sha2::{Digest, Sha256};

        let table = include_str!("../../../../dash/VENDOR.md");
        let vendored: Vec<&Asset> = ASSETS
            .iter()
            .filter(|asset| asset.path.starts_with("/vendor/"))
            .collect();
        assert_eq!(vendored.len(), 4, "four vendored files");
        for asset in vendored {
            let file = asset.path.trim_start_matches('/');
            let row = table
                .lines()
                .find(|line| line.starts_with(&format!("| `{file}`")))
                .unwrap();
            let digest = Sha256::digest(asset.body.as_bytes());
            let hex = digest.iter().fold(String::new(), |mut hex, byte| {
                let _ = write!(hex, "{byte:02x}");
                hex
            });
            assert!(row.contains(&hex), "{file}: {hex} is not in VENDOR.md");
        }
    }

    #[test]
    fn live_and_replay_routes_take_their_queries() {
        let table = [
            ("/api/range", Route::Range),
            ("/api/gates", Route::Gates),
            ("/api/backlog", Route::Backlog(BacklogQuery::default())),
            ("/api/stream", Route::Stream),
            (
                "/api/events",
                Route::Events {
                    since: 0,
                    limit: EVENTS_MAX,
                },
            ),
            (
                "/api/events?since=42&limit=10",
                Route::Events {
                    since: 42,
                    limit: 10,
                },
            ),
            (
                "/api/events?limit=100000",
                Route::Events {
                    since: 0,
                    limit: EVENTS_MAX,
                },
            ),
        ];
        for (url, expected) in table {
            assert_eq!(route("GET", url, HOST, PORT), expected, "{url}");
        }
        for bad in [
            "/api/events?since=x",
            "/api/events?limit=-1",
            "/api/events?what=1",
        ] {
            assert!(
                matches!(route("GET", bad, HOST, PORT), Route::BadRequest(_)),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_tasks_details_list_its_linked_items_and_other_nodes_omit_the_key() {
        use headwork_core::backlog::{BacklogActor, Target};
        use headwork_core::{
            Actor, Config, PermissionMode, ProjectName, Slug, TaskRequest, TaskShape,
        };
        use headwork_store::{BacklogMove, NewTask};

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        let mut store = Store::open(&db).unwrap();
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
        let config =
            Config::parse(&std::fs::read_to_string(fixture).unwrap(), "config.toml").unwrap();
        store.sync_projects(&config).unwrap();
        let new = NewTask {
            request: TaskRequest {
                project: ProjectName::new("me-sim").unwrap(),
                slug: Slug::new("linked").unwrap(),
                kind: "scene".to_owned(),
                model: None,
                effort: None,
                in_main: false,
                keep: false,
                close: headwork_core::CloseMode::Confirm,
                review: None,
                decision: None,
                merge: headwork_core::MergeMode::Ask,
            },
            brief_path: "brief.md".to_owned(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape: TaskShape::Plain,
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        let task = store
            .create_task(&config, &new, Actor::Orchestrator)
            .unwrap();
        let mut draft = headwork_core::backlog::parse(
            "## me-sim

- [ ] For you: linked
",
        )
        .items
        .remove(0);
        draft.status = BacklogStatus::Backlog;
        let item = store.add_backlog_item(&draft, Actor::User).unwrap();
        store
            .move_backlog_item(
                item.id,
                &BacklogMove {
                    link: Some(task.id),
                    ..BacklogMove::new(
                        Target::InProgress,
                        BacklogActor::Orchestrator,
                        Actor::Orchestrator,
                        true,
                    )
                },
            )
            .unwrap();
        let id = format!("task:{}", task.id.0);
        let details = node_details(&db, &id).unwrap().unwrap();
        assert_eq!(details.items, vec![(item.id, "in_progress".to_owned())]);
        let json = serde_json::to_value(&details).unwrap();
        assert!(json.get("items").is_some(), "{json}");
        let other = node_details(&db, "user").unwrap();
        if let Some(other) = other {
            let json = serde_json::to_value(&other).unwrap();
            assert!(json.get("items").is_none(), "{json}");
        }
    }

    #[test]
    fn a_change_stream_names_the_newest_event_now_and_when_the_log_grows() {
        use headwork_core::Actor;

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        let store = Store::open(&db).unwrap();
        let first = store.last_event_id().unwrap();
        let streams = Arc::new(AtomicUsize::new(1));
        let mut stream = ChangeStream {
            build: "7:9".to_owned(),
            db,
            last: None,
            quiet: 0,
            pending: Vec::new(),
            streams: Arc::clone(&streams),
        };
        let chunk = stream.next_chunk().unwrap();
        assert_eq!(
            chunk,
            format!("event: build\ndata: 7:9\n\nevent: change\ndata: {first}\n\n").into_bytes(),
            "the build and the newest id at once"
        );
        store
            .append_event(Actor::User, None, None, "probe", &serde_json::json!({}))
            .unwrap();
        let chunk = stream.next_chunk().unwrap();
        let next = store.last_event_id().unwrap();
        assert_eq!(
            chunk,
            format!("event: change\ndata: {next}\n\n").into_bytes(),
            "the new id"
        );
        drop(stream);
        assert_eq!(
            streams.load(Ordering::SeqCst),
            0,
            "a closed stream frees its place"
        );
    }

    #[test]
    fn only_a_readable_different_build_counts_as_changed() {
        let dir = tempfile::tempdir().unwrap();
        let one = dir.path().join("one");
        std::fs::write(&one, b"a").unwrap();
        let two = dir.path().join("two");
        std::fs::write(&two, b"longer").unwrap();
        let first = Stamp::of(&one).ok();
        let second = Stamp::of(&two).ok();
        assert!(build_changed(first, second), "another file");
        assert!(!build_changed(first, first), "the same file");
        assert!(!build_changed(first, None), "unreadable now");
        assert!(!build_changed(None, second), "unknown at start");
    }

    #[test]
    fn the_installed_program_sits_beside_the_running_one() {
        let installed = installed_beside(Path::new("bin/headwork.old-5.exe")).unwrap();
        assert_eq!(
            installed,
            Path::new("bin").join(crate::ops::install::program_name())
        );
    }

    #[test]
    fn the_range_and_events_answer_from_a_store_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        drop(Store::open(&db).unwrap());
        let range = answer(&db, &Route::Range);
        assert_eq!(
            range.status,
            200,
            "{}",
            String::from_utf8_lossy(&range.body)
        );
        let events = answer(&db, &Route::Events { since: 0, limit: 5 });
        let parsed: serde_json::Value = serde_json::from_slice(&events.body).unwrap();
        assert!(parsed.is_array(), "a list: {parsed}");
    }

    #[test]
    fn the_gates_answer_lists_holders_and_waiters_of_a_fixture_folder() {
        let home = std::env::temp_dir().join(format!("hw-dash-gates-{}", std::process::id()));
        let slots = home.join("slots");
        let slot = slots.join("cpu").join("slot-1");
        std::fs::create_dir_all(&slot).unwrap();
        let pid = std::process::id();
        let owner = format!(
            "pid={pid}\nnative=1\nclass=cpu\ntask=demo\ncommand=cargo test\nepoch={}\n",
            headwork_adapters::gate::epoch_now()
        );
        std::fs::write(slot.join("owner"), &owner).unwrap();
        std::fs::write(slots.join("cpu").join(format!("wait-{pid}")), &owner).unwrap();
        let dir = slots.to_string_lossy().replace(char::from(92), "/");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
        let base = std::fs::read_to_string(fixture).unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!("{base}\n[gates]\ndir = \"{dir}\"\n"),
        )
        .unwrap();
        let reply = answer(&home.join("state.db"), &Route::Gates);
        assert_eq!(reply.status, 200, "gates");
        let body: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
        let cpu = body["classes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|class| class["class"] == "cpu")
            .unwrap();
        assert_eq!(cpu["used"], 1, "used");
        assert!(cpu["count"].as_u64().unwrap() >= 1, "count");
        let holder = &cpu["holders"][0];
        assert_eq!(holder["task"], "demo", "holder task");
        assert_eq!(holder["command"], "cargo test", "holder command");
        assert_eq!(holder["slot"], 1, "holder slot");
        assert!(
            holder["age_s"].is_u64() && holder["stale"] == false && holder["legacy"] == false,
            "holder fields"
        );
        let waiter = &cpu["waiters"][0];
        assert_eq!(waiter["task"], "demo", "waiter task");
        assert!(waiter["age_s"].is_u64(), "waiter age");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_backlog_query_defaults_to_open_and_rejects_the_unknown() {
        assert_eq!(backlog_query(""), Ok(BacklogQuery::default()));
        let all = backlog_query("state=all&project=me-sim&owner=user").unwrap();
        assert_eq!(all.statuses, [], "all statuses");
        assert_eq!(all.project.as_deref(), Some("me-sim"), "project");
        assert_eq!(all.owner, Some(BacklogOwner::User), "owner");
        assert_eq!(
            backlog_query("state=done").unwrap().statuses,
            [ItemStatus::Done],
            "done"
        );
        assert_eq!(
            backlog_query("state=dropped").unwrap().statuses,
            [ItemStatus::Cancelled],
            "the old word dropped is cancelled"
        );
        assert_eq!(
            backlog_query("status=blocked").unwrap().statuses,
            [ItemStatus::Blocked],
            "a status"
        );
        for bad in [
            "state=late",
            "status=dropped-ish",
            "owner=nobody",
            "limit=3",
            "project=%zz",
        ] {
            assert!(backlog_query(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_backlog_route_needs_get_and_a_loopback_host() {
        let host = Some("127.0.0.1:8740");
        assert_eq!(
            route("GET", "/api/backlog", host, 8740),
            Route::Backlog(BacklogQuery::default())
        );
        assert!(matches!(
            route("GET", "/api/backlog?x=1", host, 8740),
            Route::BadRequest(_)
        ));
        assert_eq!(
            route("POST", "/api/backlog", host, 8740),
            Route::MethodNotAllowed
        );
        assert_eq!(route("GET", "/api/backlog", None, 8740), Route::BadHost);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one store, built once, read after each change"
    )]
    fn the_backlog_answer_holds_items_waiting_ids_and_today() {
        use headwork_core::backlog::BacklogStatus;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        let mut store = Store::open(&db).unwrap();
        let draft = |text: &str, owner, status| headwork_core::backlog::BacklogDraft {
            project: "demo".to_owned(),
            section: None,
            text: text.to_owned(),
            notes: Vec::new(),
            status,
            owner,
            added: None,
            not_before: None,
            due: None,
            done_on: None,
            done_note: None,
        };
        let actor = headwork_core::Actor::User;
        let mine = store
            .add_backlog_item(
                &draft(
                    "decide <b>this</b>",
                    BacklogOwner::User,
                    BacklogStatus::Backlog,
                ),
                actor,
            )
            .unwrap();
        store
            .add_backlog_item(
                &draft("build it", BacklogOwner::Agent, BacklogStatus::Backlog),
                actor,
            )
            .unwrap();
        let old = store
            .add_backlog_item(
                &draft("old", BacklogOwner::Agent, BacklogStatus::Backlog),
                actor,
            )
            .unwrap();
        store
            .move_backlog_item(
                old.id,
                &headwork_store::BacklogMove::new(
                    headwork_core::backlog::Target::Done,
                    headwork_core::backlog::BacklogActor::User,
                    actor,
                    true,
                ),
            )
            .unwrap();
        drop(store);
        let reply = answer(&db, &Route::Backlog(BacklogQuery::default()));
        assert_eq!(
            reply.status,
            200,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        let body: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(body["items"].as_array().unwrap().len(), 2, "open only");
        assert_eq!(body["waiting"], serde_json::json!([mine.id]), "waiting");
        assert_eq!(body["today"].as_str().unwrap().len(), 10, "today");
        assert_eq!(
            body["analyzed"],
            serde_json::json!([]),
            "no analysis logged yet"
        );
        assert_eq!(
            body["startable"],
            serde_json::json!([mine.id]),
            "the user's own item is startable"
        );
        let conn = rusqlite::Connection::open(&db).unwrap();
        let built = body["items"][1]["id"].as_i64().unwrap();
        conn.execute(
            "INSERT INTO events (at, actor, type, data) VALUES ('2026-11-29T00:00:00Z', 'user', 'backlog-moved', ?1)",
            [serde_json::json!({"item": built, "kind": "analysis"}).to_string()],
        )
        .unwrap();
        let again = answer(&db, &Route::Backlog(BacklogQuery::default()));
        let body: serde_json::Value = serde_json::from_slice(&again.body).unwrap();
        assert_eq!(
            body["analyzed"],
            serde_json::json!([built]),
            "an analysis event marks the agent item"
        );
        assert_eq!(
            body["startable"],
            serde_json::json!([mine.id, built]),
            "and makes it startable"
        );
        conn.execute(
            "UPDATE backlog_items SET parent_id = ?1 WHERE id = ?2",
            [mine.id, built],
        )
        .unwrap();
        let again = answer(&db, &Route::Backlog(BacklogQuery::default()));
        let body: serde_json::Value = serde_json::from_slice(&again.body).unwrap();
        assert_eq!(
            body["items"][1]["parent"], mine.id,
            "the child names its epic"
        );
        assert_eq!(
            body["analyzed"],
            serde_json::json!([built]),
            "analysis stays logged"
        );
        assert_eq!(body["items"][0]["text"], "decide <b>this</b>", "text");
        assert_eq!(body["items"][0]["status"], "backlog", "status");
        let every = answer(
            &db,
            &Route::Backlog(BacklogQuery {
                statuses: Vec::new(),
                ..BacklogQuery::default()
            }),
        );
        let body: serde_json::Value = serde_json::from_slice(&every.body).unwrap();
        assert_eq!(body["items"].as_array().unwrap().len(), 3, "all states");
    }

    #[test]
    fn the_kanban_route_takes_its_query_and_is_get_only() {
        let host = Some("127.0.0.1:8740");
        assert_eq!(
            route("GET", "/api/kanban", host, 8740),
            Route::Kanban(KanbanQuery::default())
        );
        assert_eq!(
            route(
                "GET",
                "/api/kanban?project=me-sim&recent_days=5",
                host,
                8740
            ),
            Route::Kanban(KanbanQuery {
                project: Some("me-sim".to_owned()),
                recent_days: 5,
            })
        );
        for bad in [
            "/api/kanban?x=1",
            "/api/kanban?recent_days=0",
            "/api/kanban?recent_days=abc",
            "/api/kanban?recent_days=5000",
            "/api/kanban?done=5",
        ] {
            assert!(
                matches!(route("GET", bad, host, 8740), Route::BadRequest(_)),
                "{bad}"
            );
        }
        assert_eq!(
            route("POST", "/api/kanban", host, 8740),
            Route::MethodNotAllowed
        );
        assert_eq!(route("GET", "/api/kanban", None, 8740), Route::BadHost);
    }

    #[test]
    fn the_history_route_takes_its_filters_and_page_and_is_get_only() {
        let host = Some("127.0.0.1:8740");
        assert_eq!(
            route("GET", "/api/history", host, 8740),
            Route::History(HistoryQuery {
                filter: HistoryFilter::default()
            })
        );
        let full = route(
            "GET",
            concat!(
                "/api/history?project=me-sim&epic=250&outcome=cancelled&from=2026-11-01&to=2026-11-30",
                "&q=pull%20request&after=2026-11-29:42&limit=10"
            ),
            host,
            8740,
        );
        let wanted = HistoryFilter {
            project: Some("me-sim".to_owned()),
            epic: Some(250),
            outcome: Some(ItemStatus::Cancelled),
            from: Some("2026-11-01".to_owned()),
            to: Some("2026-11-30".to_owned()),
            within_days: None,
            text: Some("pull request".to_owned()),
            after: HistoryCursor::parse("2026-11-29:42"),
            limit: 10,
        };
        assert_eq!(full, Route::History(HistoryQuery { filter: wanted }));
        for bad in [
            "/api/history?x=1",
            "/api/history?epic=0",
            "/api/history?epic=abc",
            "/api/history?outcome=open",
            "/api/history?from=yesterday",
            "/api/history?to=2026-13-40",
            "/api/history?after=nonsense",
            "/api/history?limit=0",
            "/api/history?limit=201",
        ] {
            assert!(
                matches!(route("GET", bad, host, 8740), Route::BadRequest(_)),
                "{bad}"
            );
        }
        assert_eq!(
            route("POST", "/api/history", host, 8740),
            Route::MethodNotAllowed
        );
        assert_eq!(route("GET", "/api/history", None, 8740), Route::BadHost);
    }

    #[test]
    fn the_history_answer_pages_finished_items_and_the_board_strip_lists_the_recent_ones() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        let mut store = Store::open(&db).unwrap();
        let mut ids = Vec::new();
        for text in ["one", "two", "three"] {
            let item = store
                .add_backlog_item(
                    &headwork_core::backlog::BacklogDraft {
                        project: "demo".to_owned(),
                        section: None,
                        text: text.to_owned(),
                        notes: Vec::new(),
                        status: BacklogStatus::Backlog,
                        owner: BacklogOwner::User,
                        added: None,
                        not_before: None,
                        due: None,
                        done_on: None,
                        done_note: None,
                    },
                    headwork_core::Actor::User,
                )
                .unwrap();
            ids.push(item.id);
        }
        for (id, target) in [
            (ids[0], headwork_core::backlog::Target::Done),
            (ids[1], headwork_core::backlog::Target::Cancelled),
        ] {
            store
                .move_backlog_item(
                    id,
                    &headwork_store::BacklogMove::new(
                        target,
                        headwork_core::backlog::BacklogActor::User,
                        headwork_core::Actor::User,
                        true,
                    ),
                )
                .unwrap();
        }
        drop(store);
        let first = answer(
            &db,
            &route("GET", "/api/history?limit=1", Some("127.0.0.1:8740"), 8740),
        );
        assert_eq!(
            first.status,
            200,
            "{}",
            String::from_utf8_lossy(&first.body)
        );
        let body: serde_json::Value = serde_json::from_slice(&first.body).unwrap();
        assert_eq!(body["total"], 2, "two finished");
        assert_eq!(
            body["items"].as_array().unwrap().len(),
            1,
            "one on the page"
        );
        assert_eq!(
            body["items"][0]["item"]["id"], ids[1],
            "the cancelled one is newest"
        );
        let cursor = body["next"].as_str().unwrap().to_owned();
        let second = answer(
            &db,
            &route(
                "GET",
                &format!("/api/history?limit=1&after={cursor}"),
                Some("127.0.0.1:8740"),
                8740,
            ),
        );
        let body: serde_json::Value = serde_json::from_slice(&second.body).unwrap();
        assert_eq!(body["items"][0]["item"]["id"], ids[0], "the next page");
        assert!(body["next"].is_null(), "the end");
        let board = answer(&db, &Route::Kanban(KanbanQuery::default()));
        let board: serde_json::Value = serde_json::from_slice(&board.body).unwrap();
        assert_eq!(board["recent_total"], 2, "both finished today");
        assert_eq!(board["recent"].as_array().unwrap().len(), 2);
        let on_board: usize = board["columns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|column| column["cards"].as_array().unwrap().len())
            .sum();
        assert_eq!(on_board, 0, "the open item is not groomed, so no card");
    }

    #[test]
    fn the_history_tab_is_a_page_view_that_writes_text_only_and_reopens_through_the_write_route() {
        let find = |path: &str| ASSETS.iter().find(|asset| asset.path == path).unwrap().body;
        let script = find("/history.js");
        for banned in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
        ] {
            assert!(!script.contains(banned), "history.js uses {banned}");
        }
        for needle in [
            r#"headworkWrite("/api/items/" + encodeURIComponent(String(row.item.id)) + "/reopen""#,
            "window.headworkCanWrite()",
            r#"fetch("/api/history?" + "#,
            "location.hash",
            r#"rel = "noopener noreferrer""#,
            r#""hs-row kind-" + item.status"#,
        ] {
            assert!(script.contains(needle), "history.js lacks {needle}");
        }
        assert!(
            !script.contains("method:"),
            "the tab writes through token.js only"
        );
        let css = find("/history.css").replace("\r\n", "\n");
        for rule in [
            ".hs-row.kind-done {\n  border-left-color: var(--blue);",
            ".hs-row.kind-cancelled {\n  border-left-color: var(--violet);",
            ".hs-row.kind-cancelled .hs-text {\n  text-decoration: line-through;",
        ] {
            assert!(css.contains(rule), "history.css lacks {rule}");
        }
        let page = ASSETS[0].body;
        assert!(page.contains(r#"id="view-history""#), "the History button");
        assert!(page.contains(r#"id="history""#), "the History pane");
        assert!(page.contains("/history.css"), "the page loads history.css");
        assert!(
            page.find("/kanban.js").unwrap() < page.find("/history.js").unwrap(),
            "history.js loads after kanban.js"
        );
        let board = find("/kanban.js");
        assert!(
            board.contains("Finished in the last 2 days"),
            "the Finished strip"
        );
        assert!(!board.contains("Done / cancelled"), "no merged Done column");
    }

    #[test]
    fn the_backlog_answer_colours_every_epic_as_the_kanban_answer_does() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        let mut store = Store::open(&db).unwrap();
        for text in ["first", "second", "third"] {
            store
                .add_backlog_item(
                    &headwork_core::backlog::BacklogDraft {
                        project: "demo".to_owned(),
                        section: None,
                        text: text.to_owned(),
                        notes: Vec::new(),
                        status: BacklogStatus::Backlog,
                        owner: BacklogOwner::User,
                        added: None,
                        not_before: None,
                        due: None,
                        done_on: None,
                        done_note: None,
                    },
                    headwork_core::Actor::User,
                )
                .unwrap();
        }
        drop(store);
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE backlog_items SET kind = 'epic' WHERE id IN (1, 3)",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE backlog_items SET status = 'cancelled' WHERE id = 1",
            [],
        )
        .unwrap();
        drop(conn);
        let colors = |route: &Route| {
            let reply = answer(&db, route);
            let body: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
            body["epics"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tag| (tag["id"].clone(), tag["color"].clone()))
                .collect::<Vec<_>>()
        };
        let backlog = colors(&Route::Backlog(BacklogQuery::default()));
        assert_eq!(backlog.len(), 2, "the cancelled epic keeps its rank");
        assert_eq!(
            backlog,
            colors(&Route::Kanban(KanbanQuery::default())),
            "the same colours as the board"
        );
    }

    #[test]
    fn the_kanban_answer_has_columns_lanes_and_the_waiting_ids() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.db");
        let mut store = Store::open(&db).unwrap();
        store
            .add_backlog_item(
                &headwork_core::backlog::BacklogDraft {
                    project: "demo".to_owned(),
                    section: None,
                    text: "wanted".to_owned(),
                    notes: Vec::new(),
                    status: BacklogStatus::Backlog,
                    owner: BacklogOwner::User,
                    added: None,
                    not_before: None,
                    due: None,
                    done_on: None,
                    done_note: None,
                },
                headwork_core::Actor::User,
            )
            .unwrap();
        drop(store);
        let reply = answer(&db, &Route::Kanban(KanbanQuery::default()));
        assert_eq!(
            reply.status,
            200,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        let body: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(body["columns"].as_array().unwrap().len(), 5, "five columns");
        assert_eq!(
            body["recent"].as_array().unwrap().len(),
            0,
            "nothing finished"
        );
        assert_eq!(
            body["columns"][0]["count"], 0,
            "an ungroomed item is no card"
        );
        assert_eq!(body["epics"].as_array().unwrap().len(), 0, "no epics");
        assert_eq!(body["unlinked"].as_array().unwrap().len(), 0, "no tasks");
    }

    #[test]
    fn the_board_groups_by_epic_only_on_request_colours_epics_and_caps_columns() {
        let find = |path: &str| ASSETS.iter().find(|asset| asset.path == path).unwrap().body;
        let script = find("/kanban.js");
        let css = find("/kanban.css").replace("\r\n", "\n");
        for needle in [
            "let groupByEpic = false;",
            r#"groupByEpic ? "lane" : "project_lane""#,
            "const DEFAULT_CAP = 10;",
            r#""show all""#,
            r#""epic-chip epic-c" + tag.color"#,
            r#"" hidden""#,
        ] {
            assert!(script.contains(needle), "kanban.js lacks {needle}");
        }
        for rule in [
            "--epic-11:",
            ".epic-c11 {",
            ".kb-head {\n  height: 24px;",
            "white-space: nowrap;",
        ] {
            assert!(css.contains(rule), "kanban.css lacks {rule}");
        }
    }

    #[test]
    fn the_board_marks_done_and_cancelled_cards_by_badge_and_colour() {
        let find = |path: &str| ASSETS.iter().find(|asset| asset.path == path).unwrap().body;
        let script = find("/kanban.js");
        let css = find("/kanban.css");
        for needle in [
            r#"make("div", "kb-card kind-" + item.status"#,
            r#"chip("✓ done" + (item.done_on ? " " + item.done_on : ""), "kind-done")"#,
            r#"chip("✕ cancelled", "kind-cancelled")"#,
            r#"if (item.status === "cancelled") {"#,
        ] {
            assert!(script.contains(needle), "kanban.js lacks {needle}");
        }
        for rule in [
            ".kb-card.kind-done {\n  border-left: 4px solid var(--blue);",
            ".kb-card.kind-cancelled {\n  border-left: 4px solid var(--violet);",
            ".kb-card.kind-cancelled .kb-text {\n  text-decoration: line-through;",
            "#board .chip.kind-done {\n  color: var(--blue);",
            "#board .chip.kind-cancelled {\n  color: var(--violet);",
            "grid-template-columns: repeat(5, minmax(180px, 1fr));",
        ] {
            assert!(
                css.replace("\r\n", "\n").contains(rule),
                "kanban.css lacks {rule}"
            );
        }
        assert!(
            !script.contains("cancelledOpen"),
            "no separate cancelled column"
        );
        assert!(
            !script.contains("cancelled: \"Cancelled\""),
            "no cancelled column title"
        );
    }

    #[test]
    fn the_board_script_writes_text_only_and_encodes_what_it_fetches() {
        let script = ASSETS
            .iter()
            .find(|asset| asset.path == "/kanban.js")
            .unwrap()
            .body;
        for banned in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
        ] {
            assert!(!script.contains(banned), "kanban.js uses {banned}");
        }
        assert!(!script.contains("method:"), "the board never writes");
        for (at, _) in script.match_indices("fetch(") {
            let rest = script.get(at + "fetch(".len()..).unwrap_or_default();
            let argument = rest.split([',', ')']).next().unwrap_or_default();
            assert!(
                !argument.contains('+'),
                "a fetch builds its path inline: {argument}"
            );
        }
        let url = script
            .split("function url()")
            .nth(1)
            .and_then(|rest| {
                rest.split(
                    "
  }",
                )
                .next()
            })
            .unwrap();
        assert!(url.contains("encodeURIComponent"), "the project is encoded");
        let page = ASSETS[0].body;
        for file in ["/kanban.css", "/kanban.js"] {
            assert!(page.contains(file), "the page loads {file}");
        }
        assert!(
            page.find("/app.js").unwrap() < page.find("/kanban.js").unwrap(),
            "kanban.js loads after app.js"
        );
    }

    #[test]
    fn the_ticket_panel_writes_text_only_fetches_by_encoded_helpers_and_loads_before_the_board() {
        let find = |path: &str| ASSETS.iter().find(|asset| asset.path == path).unwrap().body;
        for file in ["/ticket.js", "/markdown.js"] {
            let script = find(file);
            for banned in [
                "innerHTML",
                "outerHTML",
                "insertAdjacentHTML",
                "document.write",
                "eval(",
            ] {
                assert!(!script.contains(banned), "{file} uses {banned}");
            }
        }
        let script = find("/ticket.js");
        assert!(
            !script.contains("method:"),
            "the panel writes through token.js only"
        );
        for (at, _) in script.match_indices("fetch(") {
            let rest = script.get(at + "fetch(".len()..).unwrap_or_default();
            let argument = rest.split([',', ')']).next().unwrap_or_default();
            assert!(
                !argument.contains('+'),
                "a fetch builds its path inline: {argument}"
            );
        }
        assert!(script.contains("encodeURIComponent"), "ids are encoded");
        let page = ASSETS[0].body;
        for file in ["/ticket.css", "/ticket.js", "/markdown.js"] {
            assert!(page.contains(file), "the page loads {file}");
        }
        assert!(page.contains(r#"id="ticket""#), "the panel's element");
        assert!(
            page.find("/markdown.js").unwrap() < page.find("/ticket.js").unwrap()
                && page.find("/ticket.js").unwrap() < page.find("/kanban.js").unwrap(),
            "markdown.js, then ticket.js, then kanban.js"
        );
    }

    fn file_store(dir: &Path) -> (PathBuf, Store, i64) {
        use headwork_core::backlog::{BacklogDraft, BacklogOwner, BacklogStatus};
        let db = dir.join("state.db");
        let mut store = Store::open(&db).unwrap();
        let item = store
            .add_backlog_item(
                &BacklogDraft {
                    project: "demo".to_owned(),
                    section: None,
                    text: "shots".to_owned(),
                    notes: Vec::new(),
                    status: BacklogStatus::Backlog,
                    owner: BacklogOwner::Agent,
                    added: None,
                    not_before: None,
                    due: None,
                    done_on: None,
                    done_note: None,
                },
                headwork_core::Actor::User,
            )
            .unwrap()
            .id;
        (db, store, item)
    }

    fn record(
        store: &mut Store,
        item: i64,
        kind: headwork_core::backlog::OutputKind,
        path: &str,
    ) -> i64 {
        store
            .add_output(
                &headwork_store::NewOutput {
                    item_id: item,
                    task_id: None,
                    kind,
                    title: "Shot",
                    body: "",
                    url: None,
                    path: Some(path),
                    meta: None,
                    created_by: "user",
                },
                headwork_core::Actor::User,
            )
            .unwrap()
            .id
    }

    #[test]
    fn the_output_file_route_takes_two_ids_and_is_get_only_behind_the_host_check() {
        let host = Some("127.0.0.1:8740");
        assert_eq!(
            route("GET", "/api/items/4/outputs/9/file", host, 8740),
            Route::OutputFile { item: 4, output: 9 }
        );
        for bad in [
            "/api/items/4/outputs/x/file",
            "/api/items/0/outputs/9/file",
            "/api/items/4/outputs/9/file?x=1",
            "/api/items/4/files/9/file",
            "/api/items/outputs/9/file",
        ] {
            assert!(
                matches!(route("GET", bad, host, 8740), Route::BadRequest(_)),
                "{bad}"
            );
        }
        assert_eq!(
            route(
                "GET",
                "/api/items/4/outputs/9/file",
                Some("evil.example:8740"),
                8740
            ),
            Route::BadHost
        );
        assert_eq!(
            route("POST", "/api/items/4/outputs/9/file", host, 8740),
            Route::MethodNotAllowed
        );
    }

    #[test]
    fn the_output_view_route_takes_two_ids_and_is_get_only_behind_the_host_check() {
        let host = Some("127.0.0.1:8740");
        assert_eq!(
            route("GET", "/api/items/4/outputs/9/view", host, 8740),
            Route::OutputView { item: 4, output: 9 }
        );
        for bad in [
            "/api/items/4/outputs/x/view",
            "/api/items/0/outputs/9/view",
            "/api/items/4/outputs/9/view?path=C:/Windows/win.ini",
            "/api/items/4/outputs/../9/view",
            "/api/items/outputs/9/view",
        ] {
            assert!(
                matches!(route("GET", bad, host, 8740), Route::BadRequest(_)),
                "{bad}"
            );
        }
        assert_eq!(
            route(
                "GET",
                "/api/items/4/outputs/9/view",
                Some("evil.example:8740"),
                8740
            ),
            Route::BadHost
        );
        assert_eq!(
            route("POST", "/api/items/4/outputs/9/view", host, 8740),
            Route::MethodNotAllowed
        );
    }

    fn view_world() -> (tempfile::TempDir, PathBuf, Store, i64, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            format!(
                "[machine]
host = \"wmux\"

[hooks]
brief_writable = [\"{}\"]
",
                slashed(&notes)
            ),
        )
        .unwrap();
        let (db, store, item) = file_store(dir.path());
        (dir, db, store, item, notes)
    }

    #[test]
    fn a_text_output_is_viewed_as_plain_text_with_its_source_and_disk_state() {
        use headwork_core::backlog::OutputKind;
        let (_dir, db, mut store, item, notes) = view_world();
        let old = notes.join("old.md");
        std::fs::write(&old, "<script>alert(1)</script> from disk").unwrap();
        let from_disk = record(&mut store, item, OutputKind::Report, &slashed(&old));
        let reply = answer(
            &db,
            &Route::OutputView {
                item,
                output: from_disk,
            },
        );
        assert_eq!(
            reply.status,
            200,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        assert_eq!(reply.content_type, PLAIN_TEXT);
        assert_eq!(reply.body, b"<script>alert(1)</script> from disk");
        assert!(
            reply
                .headers
                .contains(&("X-Headwork-Source", "disk".to_owned())),
            "{:?}",
            reply.headers
        );
        let edited = notes.join("edited.md");
        std::fs::write(&edited, "edited by hand").unwrap();
        let stored = store
            .add_output(
                &headwork_store::NewOutput {
                    item_id: item,
                    task_id: None,
                    kind: OutputKind::Report,
                    title: "Report",
                    body: "as stored",
                    url: None,
                    path: Some(&slashed(&edited)),
                    meta: None,
                    created_by: "user",
                },
                headwork_core::Actor::User,
            )
            .unwrap()
            .id;
        let reply = answer(
            &db,
            &Route::OutputView {
                item,
                output: stored,
            },
        );
        assert_eq!(reply.body, b"as stored");
        assert_eq!(
            reply.headers,
            vec![
                ("X-Headwork-Source", "store".to_owned()),
                ("X-Headwork-Disk", "changed".to_owned()),
            ]
        );
    }

    #[test]
    fn the_output_view_refuses_a_missing_file_a_file_kind_another_item_and_a_file_outside() {
        use headwork_core::backlog::OutputKind;
        let (dir, db, mut store, item, notes) = view_world();
        let stored = record(
            &mut store,
            item,
            OutputKind::Report,
            &slashed(&notes.join("gone-too.md")),
        );
        let gone = record(
            &mut store,
            item,
            OutputKind::Note,
            &slashed(&notes.join("gone.md")),
        );
        let reply = answer(&db, &Route::OutputView { item, output: gone });
        assert_eq!(reply.status, 404);
        assert!(String::from_utf8_lossy(&reply.body).contains("\"missing\":true"));
        let shot = notes.join("shot.png");
        std::fs::write(&shot, b"png").unwrap();
        let preview = record(&mut store, item, OutputKind::Preview, &slashed(&shot));
        assert_eq!(
            answer(
                &db,
                &Route::OutputView {
                    item,
                    output: preview
                }
            )
            .status,
            404,
            "a preview"
        );
        assert_eq!(
            answer(
                &db,
                &Route::OutputView {
                    item: item + 1,
                    output: stored
                }
            )
            .status,
            404,
            "another item"
        );
        let outside = dir.path().join("secret.md");
        std::fs::write(&outside, "secret").unwrap();
        let away = record(&mut store, item, OutputKind::Report, &slashed(&outside));
        let reply = answer(&db, &Route::OutputView { item, output: away });
        assert_eq!(reply.status, 403);
        assert!(!String::from_utf8_lossy(&reply.body).contains("secret"));
    }

    #[test]
    fn the_output_view_answers_404_for_a_link_without_text_and_500_with_its_header_for_a_locked_file()
     {
        use headwork_core::backlog::OutputKind;
        let (_dir, db, mut store, item, notes) = view_world();
        let note = notes.join("note.md");
        std::fs::write(&note, "text").unwrap();
        let link = store
            .add_output(
                &headwork_store::NewOutput {
                    item_id: item,
                    task_id: None,
                    kind: OutputKind::Link,
                    title: "Link",
                    body: "",
                    url: Some("https://example.com"),
                    path: Some(&slashed(&note)),
                    meta: None,
                    created_by: "user",
                },
                headwork_core::Actor::User,
            )
            .unwrap()
            .id;
        assert_eq!(
            answer(&db, &Route::OutputView { item, output: link }).status,
            404,
            "a link is not read"
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            let locked = notes.join("locked.md");
            std::fs::write(&locked, "text").unwrap();
            let fallback = record(&mut store, item, OutputKind::Report, &slashed(&locked));
            let with_body = store
                .add_output(
                    &headwork_store::NewOutput {
                        item_id: item,
                        task_id: None,
                        kind: OutputKind::Report,
                        title: "Stored",
                        body: "text",
                        url: None,
                        path: Some(&slashed(&locked)),
                        meta: None,
                        created_by: "user",
                    },
                    headwork_core::Actor::User,
                )
                .unwrap()
                .id;
            let _held = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&locked)
                .unwrap();
            let reply = answer(
                &db,
                &Route::OutputView {
                    item,
                    output: fallback,
                },
            );
            assert_eq!(
                reply.status,
                500,
                "{}",
                String::from_utf8_lossy(&reply.body)
            );
            let reply = answer(
                &db,
                &Route::OutputView {
                    item,
                    output: with_body,
                },
            );
            assert_eq!(reply.status, 200);
            assert!(
                reply
                    .headers
                    .contains(&("X-Headwork-Disk", "unreadable".to_owned())),
                "{:?}",
                reply.headers
            );
        }
    }

    #[test]
    fn a_viewed_text_goes_out_as_plain_text_with_nosniff_the_csp_and_its_own_headers() {
        let response = response_of(Answer {
            status: 200,
            content_type: PLAIN_TEXT,
            body: b"<script>alert(1)</script>".to_vec(),
            headers: vec![
                ("X-Headwork-Source", "store".to_owned()),
                ("X-Headwork-Disk", "same".to_owned()),
            ],
        });
        let sent = |field: &'static str| {
            response
                .headers()
                .iter()
                .find(|header| header.field.equiv(field))
                .map(|header| header.value.as_str().to_owned())
        };
        assert_eq!(sent("Content-Type").as_deref(), Some(PLAIN_TEXT));
        assert_eq!(sent("X-Content-Type-Options").as_deref(), Some("nosniff"));
        assert!(
            sent("Content-Security-Policy").is_some_and(|csp| csp.contains("default-src 'self'")),
            "{:?}",
            sent("Content-Security-Policy")
        );
        assert_eq!(sent("X-Headwork-Source").as_deref(), Some("store"));
        assert_eq!(sent("X-Headwork-Disk").as_deref(), Some("same"));
    }

    #[test]
    fn a_config_that_does_not_load_is_named_when_a_file_would_be_read() {
        use headwork_core::backlog::OutputKind;
        let (dir, db, mut store, item, notes) = view_world();
        std::fs::write(
            dir.path().join("config.toml"),
            "[hooks
",
        )
        .unwrap();
        let old = notes.join("old.md");
        std::fs::write(&old, "from disk").unwrap();
        let output = record(&mut store, item, OutputKind::Report, &slashed(&old));
        let reply = answer(&db, &Route::OutputView { item, output });
        assert_eq!(reply.status, 500);
        assert!(
            String::from_utf8_lossy(&reply.body).contains("the config did not load"),
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
    }

    #[test]
    fn a_recorded_preview_is_served_with_its_media_type() {
        use headwork_core::backlog::OutputKind;
        let dir = tempfile::tempdir().unwrap();
        let (db, mut store, item) = file_store(dir.path());
        let shot = dir.path().join("shot.png");
        std::fs::write(&shot, b"png bytes").unwrap();
        let output = record(&mut store, item, OutputKind::Preview, &slashed(&shot));
        let reply = answer(&db, &Route::OutputFile { item, output });
        assert_eq!(reply.status, 200);
        assert_eq!(reply.content_type, "image/png");
        assert_eq!(reply.body, b"png bytes");
    }

    #[test]
    fn a_path_the_store_does_not_record_for_that_item_is_refused() {
        use headwork_core::backlog::OutputKind;
        let dir = tempfile::tempdir().unwrap();
        let (db, mut store, item) = file_store(dir.path());
        let secret = dir.path().join("secret.png");
        std::fs::write(&secret, b"x").unwrap();
        let note = store
            .add_output(
                &headwork_store::NewOutput {
                    item_id: item,
                    task_id: None,
                    kind: OutputKind::Note,
                    title: "Note",
                    body: "text",
                    url: None,
                    path: Some(&slashed(&secret)),
                    meta: None,
                    created_by: "user",
                },
                headwork_core::Actor::User,
            )
            .unwrap()
            .id;
        for (item, output, why) in [
            (item, note, "a note is not a file output"),
            (item, 9999, "an unknown output"),
            (item + 1, note, "another item's output"),
        ] {
            assert_eq!(
                answer(&db, &Route::OutputFile { item, output }).status,
                404,
                "{why}"
            );
        }
    }

    #[test]
    fn only_images_and_video_are_served_even_when_recorded() {
        use headwork_core::backlog::OutputKind;
        let dir = tempfile::tempdir().unwrap();
        let (db, mut store, item) = file_store(dir.path());
        let page = dir.path().join("page.html");
        std::fs::write(&page, b"<script>1</script>").unwrap();
        let output = record(&mut store, item, OutputKind::Preview, &slashed(&page));
        assert_eq!(answer(&db, &Route::OutputFile { item, output }).status, 415);
    }

    #[test]
    fn a_missing_file_is_answered_as_missing_and_the_ticket_marks_it() {
        use headwork_core::backlog::OutputKind;
        let dir = tempfile::tempdir().unwrap();
        let (db, mut store, item) = file_store(dir.path());
        let gone = slashed(&dir.path().join("gone.mp4"));
        let output = record(&mut store, item, OutputKind::Render, &gone);
        let reply = answer(&db, &Route::OutputFile { item, output });
        assert_eq!(reply.status, 404);
        let body: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(body["missing"], true, "{body}");
        let ticket = answer(&db, &Route::Item(item));
        assert_eq!(ticket.status, 200);
        let view: serde_json::Value = serde_json::from_slice(&ticket.body).unwrap();
        assert_eq!(view["outputs"]["current"][0]["missing"], true, "{view}");
    }

    #[test]
    fn the_review_panel_lists_current_files_newest_first_with_media_type_and_missing() {
        use headwork_core::backlog::OutputKind;
        let dir = tempfile::tempdir().unwrap();
        let (db, mut store, item) = file_store(dir.path());
        let old = dir.path().join("old.png");
        let new = dir.path().join("new.mp4");
        std::fs::write(&old, b"a").unwrap();
        std::fs::write(&new, b"b").unwrap();
        let first = record(&mut store, item, OutputKind::Preview, &slashed(&old));
        record(&mut store, item, OutputKind::Preview, &slashed(&old));
        let gone = record(
            &mut store,
            item,
            OutputKind::Render,
            &slashed(&dir.path().join("gone.webm")),
        );
        let clip = record(&mut store, item, OutputKind::Render, &slashed(&new));
        store
            .add_output(
                &headwork_store::NewOutput {
                    item_id: item,
                    task_id: None,
                    kind: OutputKind::Preview,
                    title: "Pathless preview",
                    body: "",
                    url: Some("https://example.com/clip"),
                    path: None,
                    meta: None,
                    created_by: "user",
                },
                headwork_core::Actor::User,
            )
            .unwrap();
        let found = crate::ops::dash_analysis::analysis(&db, item)
            .unwrap()
            .unwrap();
        let ids: Vec<i64> = found.files.iter().map(|file| file.output).collect();
        assert_eq!(ids.len(), 3, "the replaced row is not listed: {ids:?}");
        assert!(!ids.contains(&first), "{ids:?}");
        assert_eq!(found.files[0].output, clip, "newest first");
        assert_eq!(found.files[0].media_type, Some("video/mp4"));
        assert!(!found.files[0].missing);
        let gone = found.files.iter().find(|file| file.output == gone).unwrap();
        assert!(gone.missing, "a vanished file is flagged");
        assert_eq!(gone.media_type, Some("video/webm"));
    }
}
