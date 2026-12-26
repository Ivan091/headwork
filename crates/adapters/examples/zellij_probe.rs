//! A live probe of the Zellij host: one trait method per call, run by hand against real Zellij sessions.
//!
//! `cargo run -p headwork-adapters --example zellij_probe -- <command> ...`. Every session it touches must be named
//! `hw-...`, so it never reaches a session someone else uses. Pane labels go to `target/zellij-probe` under the
//! current folder. The host runs with `zellij_sessions = "project"`, so `ensure-in` opens a tab of a project session and
//! a `<session>#<tab_id>` id names that tab wherever a session is asked for. The commands and what they check are in
//! `docs/zellij.md`, "Trial 2026-12" and "Tabs".

use std::error::Error;
use std::io::Write;
use std::path::{Path, PathBuf};

use headwork_adapters::host::zellij::{Cli, Runner, Sidebar, TOUCH_WAIT, Zellij};
use headwork_adapters::host::{
    AgentId, Choice, Key, PaneId, SidebarState, SidebarStatus, SidebarTask, SurfaceId, Target,
    TerminalHost, WorkspaceId,
};
use headwork_adapters::proc::{self, OwnedChild};
use headwork_core::watch;

const USAGE: &str = "usage: zellij_probe [--sidebar <layout file>] <command> ...
  ping | workspaces | panes | states
  ensure <session> <cwd> | ensure-in <project session> <tab title> <cwd>
  spawn <session> <cwd> <label> [--pane <id> [--replace]] -- <argv...>
  layout <session> | surfaces <session> | close-workspace <session>
  split <surface> [down] | split-pane <session> <pane>
  screen <surface> [lines] | prompt <surface> | text <surface> <text> | key <surface> enter|esc|ctrl-<c>|<char>
  rename <surface> <title> | focus <surface> | close <surface> | kill <agent>
  blocked <surface> <question> [<key>=<label>...] | unblocked <surface> | notify <text>
  state <surface> running|waiting|pending|done|idle <message>   what the sidebar shows; needs --sidebar
  touch <session>     one real-client Enter (the touch); then leave the session with `Ctrl o w` to see it survive
  stray <session> <surface> <touches>   touches the session that many times, then fails when the DA1 reply is on the surface
  hold -- <argv...>   runs argv in a kill-on-close Job Object and waits, as `headwork launch` runs claude";

const PREFIX: &str = "hw-";

type Outcome = Result<(), Box<dyn Error>>;

fn main() -> Outcome {
    headwork_adapters::std_handles::keep_from_children();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let sidebar = if args.first().is_some_and(|word| word == "--sidebar") {
        let layout = PathBuf::from(arg(&args, 1, "layout file")?);
        args.drain(..2);
        Some(Sidebar::new(layout))
    } else {
        None
    };
    let host = Zellij::new(Cli::locate(None), PathBuf::from("target/zellij-probe"))
        .with_project_sessions(true)
        .with_sidebar(sidebar);
    let mut out = std::io::stdout().lock();
    let Some((command, rest)) = args.split_first() else {
        writeln!(out, "{USAGE}")?;
        return Ok(());
    };
    if command == "touch" {
        let session = guarded(&arg(rest, 0, "session")?)?.to_owned();
        Cli::locate(None).touch_client(&session, TOUCH_WAIT)?;
        writeln!(out, "touched {session}")?;
        return Ok(());
    }
    if command == "stray" {
        return stray(&host, &mut out, rest);
    }
    run(&host, &mut out, command, rest)
}

fn status(word: &str) -> Result<SidebarStatus, Box<dyn Error>> {
    Ok(match word {
        "running" => SidebarStatus::Running,
        "waiting" => SidebarStatus::Waiting(vec![SidebarTask {
            id: "probe".to_owned(),
            label: "probe work".to_owned(),
        }]),
        "pending" => SidebarStatus::Pending,
        "done" => SidebarStatus::Done,
        "idle" => SidebarStatus::Idle,
        other => return Err(format!("no status `{other}`").into()),
    })
}

const STRAY_REPLY: &str = "61;6;7;21;22;23;24;28;32;42c";

const STRAY_PAUSE: std::time::Duration = std::time::Duration::from_millis(1500);

fn stray(host: &impl TerminalHost, out: &mut impl Write, rest: &[String]) -> Outcome {
    let session = guarded(&arg(rest, 0, "session")?)?.to_owned();
    let target = SurfaceId(guarded(&arg(rest, 1, "surface")?)?.to_owned());
    let touches: u32 = arg(rest, 2, "touches")?.parse()?;
    let cli = Cli::locate(None);
    for done in 1..=touches {
        cli.touch_client(&session, TOUCH_WAIT)?;
        writeln!(out, "touch {done} of {touches}")?;
        std::thread::sleep(STRAY_PAUSE);
    }
    let screen = host.read_screen(&target, 200)?;
    if screen.text.contains(STRAY_REPLY) {
        return Err(format!("the DA1 reply `{STRAY_REPLY}` is on the screen of {target:?}").into());
    }
    writeln!(out, "no stray DA1 reply on {target:?}")?;
    Ok(())
}

fn guarded(id: &str) -> Result<&str, Box<dyn Error>> {
    if id.starts_with(PREFIX) {
        Ok(id)
    } else {
        Err(format!("`{id}` is not a probe session: names start with `{PREFIX}`").into())
    }
}

fn arg(rest: &[String], at: usize, what: &str) -> Result<String, Box<dyn Error>> {
    rest.get(at)
        .cloned()
        .ok_or_else(|| format!("missing <{what}>\n{USAGE}").into())
}

fn surface(rest: &[String]) -> Result<SurfaceId, Box<dyn Error>> {
    Ok(SurfaceId(guarded(&arg(rest, 0, "surface")?)?.to_owned()))
}

fn key(word: &str) -> Result<Key, Box<dyn Error>> {
    let lower = word.to_ascii_lowercase();
    if lower == "enter" {
        return Ok(Key::Enter);
    }
    if lower == "esc" {
        return Ok(Key::Escape);
    }
    if let Some(letter) = lower
        .strip_prefix("ctrl-")
        .and_then(|tail| tail.chars().next())
    {
        return Ok(Key::Ctrl(letter));
    }
    let mut chars = word.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Ok(Key::Char(c)),
        _ => Err(format!("unknown key `{word}`").into()),
    }
}

fn choices(words: &[String]) -> Vec<Choice> {
    words
        .iter()
        .filter_map(|word| word.split_once('='))
        .map(|(key, label)| Choice {
            id: key.to_owned(),
            label: label.to_owned(),
            key: key.to_owned(),
        })
        .collect()
}

fn spawn(host: &impl TerminalHost, out: &mut impl Write, rest: &[String]) -> Outcome {
    let session = guarded(&arg(rest, 0, "session")?)?.to_owned();
    let cwd = PathBuf::from(arg(rest, 1, "cwd")?);
    let label = arg(rest, 2, "label")?;
    let split = rest
        .iter()
        .position(|word| word == "--")
        .ok_or("missing `--` before the argv")?;
    let options = rest.get(3..split).unwrap_or_default();
    let argv = rest.get(split + 1..).unwrap_or_default().to_vec();
    let target = match options.iter().position(|word| word == "--pane") {
        Some(at) => Target::Pane {
            pane: PaneId(guarded(&arg(options, at + 1, "pane")?)?.to_owned()),
            replace_tab: options.iter().any(|word| word == "--replace"),
        },
        None => Target::Tab,
    };
    let pane = host.spawn(&WorkspaceId(session), &cwd, &label, &argv, &target)?;
    writeln!(out, "{pane:#?}")?;
    Ok(())
}

fn hold(out: &mut impl Write, rest: &[String]) -> Outcome {
    let command = rest
        .iter()
        .position(|word| word == "--")
        .and_then(|split| rest.get(split + 1..))
        .unwrap_or_default();
    let (program, words) = command.split_first().ok_or("missing the argv after `--`")?;
    proc::ignore_interrupts()?;
    let child = OwnedChild::spawn(std::process::Command::new(program).args(words))?;
    writeln!(out, "holding {} in {:?}", child.pid(), child.ownership())?;
    writeln!(out, "{:?}", child.wait()?)?;
    Ok(())
}

fn run(host: &impl TerminalHost, out: &mut impl Write, command: &str, rest: &[String]) -> Outcome {
    match command {
        "ping" => host.ping()?,
        "workspaces" => writeln!(out, "{:#?}", host.workspaces()?)?,
        "panes" => writeln!(out, "{:#?}", host.panes()?)?,
        "states" => writeln!(out, "{:#?}", host.surface_states()?)?,
        "ensure" => {
            let session = guarded(&arg(rest, 0, "session")?)?.to_owned();
            let cwd = arg(rest, 1, "cwd")?;
            writeln!(
                out,
                "{:?}",
                host.ensure_workspace(&session, Path::new(&cwd))?
            )?;
        }
        "ensure-in" => {
            let session = guarded(&arg(rest, 0, "project session")?)?.to_owned();
            let title = arg(rest, 1, "tab title")?;
            let cwd = arg(rest, 2, "cwd")?;
            writeln!(
                out,
                "{:?}",
                host.ensure_workspace_in(Some(&session), &title, Path::new(&cwd))?
            )?;
            writeln!(out, "notes: {:?}", host.take_notes())?;
        }
        "spawn" => spawn(host, out, rest)?,
        "layout" => {
            let session = guarded(&arg(rest, 0, "session")?)?.to_owned();
            writeln!(out, "{:#?}", host.layout(&WorkspaceId(session))?)?;
        }
        "surfaces" => {
            let session = guarded(&arg(rest, 0, "session")?)?.to_owned();
            writeln!(out, "{:?}", host.surfaces(&WorkspaceId(session))?)?;
        }
        "close-workspace" => {
            let session = guarded(&arg(rest, 0, "session")?)?.to_owned();
            host.close_workspace(&WorkspaceId(session))?;
        }
        "split" => {
            let down = rest.get(1).is_some_and(|word| word == "down");
            writeln!(out, "{:?}", host.split(&surface(rest)?, down)?)?;
        }
        "split-pane" => {
            let session = guarded(&arg(rest, 0, "session")?)?.to_owned();
            let pane = PaneId(guarded(&arg(rest, 1, "pane")?)?.to_owned());
            writeln!(out, "{:?}", host.split_pane(&WorkspaceId(session), &pane)?)?;
        }
        "screen" => {
            let lines = rest.get(1).map_or(Ok(40), |word| word.parse())?;
            writeln!(out, "{}", host.read_screen(&surface(rest)?, lines)?.text)?;
        }
        "prompt" => {
            let screen = host.read_screen(&surface(rest)?, 60)?;
            writeln!(
                out,
                "cursor {:?}: {:?}",
                screen.cursor,
                watch::prompt_state(&screen)
            )?;
        }
        "text" => host.send_text(&surface(rest)?, &arg(rest, 1, "text")?)?,
        "key" => host.send_key(&surface(rest)?, key(&arg(rest, 1, "key")?)?)?,
        "rename" => host.rename_surface(&surface(rest)?, &arg(rest, 1, "title")?)?,
        "focus" => host.focus(None, &surface(rest)?)?,
        "close" => host.close_surface(&surface(rest)?)?,
        "kill" => host.kill_agent(&AgentId(surface(rest)?.0))?,
        "blocked" => host.show_blocked(
            &surface(rest)?,
            &arg(rest, 1, "question")?,
            &choices(rest.get(2..).unwrap_or_default()),
        )?,
        "unblocked" => host.clear_blocked(&surface(rest)?)?,
        "state" => host.show_state(
            &surface(rest)?,
            &SidebarState {
                status: status(&arg(rest, 1, "status")?)?,
                message: arg(rest, 2, "message")?,
                task: "probe task".to_owned(),
                project: "probe".to_owned(),
            },
        )?,
        "notify" => host.notify(&arg(rest, 0, "text")?)?,
        "hold" => hold(out, rest)?,
        other => return Err(format!("unknown command `{other}`\n{USAGE}").into()),
    }
    Ok(())
}
