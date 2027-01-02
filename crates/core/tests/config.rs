//! Config parsing and validation against the fixtures in `tests/fixtures`.

#![expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]

use std::path::Path;

use headwork_core::config::{
    ConfigError, Delivery, HostChoice, ParkPolicy, PlannedStart, PushMode, TaskVars,
    TemplateProblem, TitleFacts, WorktreeCommand, ZellijSessions, check_template, expand_home,
    own_surface,
};
use headwork_core::gate::GateClass;
use headwork_core::lifecycle::MergePolicy;
use headwork_core::{Config, LayoutMode, Model, ProjectName};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn machine() -> Config {
    Config::parse(&fixture("config.toml"), "config.toml").unwrap()
}

fn project(name: &str) -> ProjectName {
    ProjectName::new(name).unwrap()
}

#[test]
fn zellij_tells_the_surface_a_program_runs_in_through_its_variables() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    };
    let zellij = env(&[("ZELLIJ_SESSION_NAME", "headwork"), ("ZELLIJ_PANE_ID", "5")]);
    assert_eq!(own_surface(zellij).as_deref(), Some("headwork:5"), "zellij");
    assert_eq!(
        own_surface(env(&[("ZELLIJ_PANE_ID", "5")])),
        None,
        "no session name"
    );
    assert_eq!(
        own_surface(env(&[("ZELLIJ_SESSION_NAME", ""), ("ZELLIJ_PANE_ID", "5")])),
        None,
        "empty"
    );
    assert_eq!(
        own_surface(env(&[("CMUX_SURFACE_ID", "UUID-1")])),
        None,
        "another host's variable"
    );
    assert_eq!(own_surface(env(&[])), None, "outside every pane");
}

#[test]
fn the_host_key_reads_only_process() {
    let text = "[machine]\nhost = \"process\"\n";
    let config = Config::parse(text, "process").unwrap();
    assert_eq!(config.machine.host, Some(HostChoice::Process), "kept");
    assert!(Config::retired_keys(text).is_empty(), "no warning");
    for host in ["wmux", "cmux", "zellij"] {
        let text = format!("[machine]\nhost = \"{host}\"\n");
        Config::parse(&text, "retired").unwrap();
        let hits = Config::retired_keys(&text);
        assert_eq!(hits.len(), 1, "one warning for {host}");
        assert_eq!(hits[0].key, "machine.host", "the key");
        assert!(hits[0].describe().contains("Zellij"), "names Zellij");
    }
}

#[test]
fn fixture_parses_with_all_three_projects() {
    let config = machine();
    let names: Vec<_> = config.projects.keys().map(ProjectName::as_str).collect();
    assert_eq!(
        names,
        ["me-sim", "me-studio", "work-service"],
        "projects in name order"
    );
}

#[test]
fn me_sim_uses_its_own_scripts() {
    let config = machine();
    let me_sim = config.project(&project("me-sim")).unwrap();
    assert_eq!(
        me_sim.deliver,
        Delivery::Command("scripts/ship.sh".to_owned()),
        "deliver"
    );
    assert_eq!(me_sim.merge, MergePolicy::Deliver, "merge");
    assert!(
        me_sim.is_main_only("car-training"),
        "car training runs in main"
    );
    assert!(!me_sim.is_main_only("scene"), "scenes run in worktrees");
    assert_eq!(
        me_sim.jobs["car-training"].park_policy,
        ParkPolicy::Checkpoint,
        "training checkpoints"
    );
    assert_eq!(
        config.allowed_models(me_sim),
        Model::ALL,
        "machine models apply"
    );
}

#[test]
fn work_repository_is_narrower() {
    let config = machine();
    let work = config.project(&project("work-service")).unwrap();
    assert_eq!(
        work.worktree_new,
        WorktreeCommand::Builtin,
        "builtin worktrees"
    );
    assert_eq!(work.deliver, Delivery::Pr, "global PR flow");
    assert_eq!(work.merge, MergePolicy::Human, "human merge");
    assert_eq!(work.push, Some(PushMode::None), "no push");
}

#[test]
fn defaults_fill_a_minimal_config() {
    let config = Config::parse("[machine]\n", "minimal").unwrap();
    assert_eq!(config.machine.push, PushMode::Claude, "default push");
    assert_eq!(config.models.default, Model::Sonnet, "default model");
    assert_eq!(config.watch.disk_warn_gb, 15, "default disk warning");
    assert!(config.projects.is_empty(), "no projects");
    assert_eq!(config.layout.mode, LayoutMode::Panes, "panes by default");
    assert_eq!(config.layout.panes.get(), 4, "four panes by default");
}

fn retired_paths(text: &str) -> Vec<String> {
    Config::retired_keys(text)
        .into_iter()
        .map(|hit| hit.key)
        .collect()
}

#[test]
fn a_dash_table_loads_as_retired_and_is_ignored() {
    let text = "[machine]
[dash]
enabled = true
port = 8740
";
    Config::parse(text, "retired").unwrap();
    assert_eq!(retired_paths(text), ["dash"], "the table is named once");
}

#[test]
fn the_backlog_export_and_notes_repository_keys_load_as_retired() {
    let text = "[machine]
[backlog]
file = \"S:/x/backlog.md\"
leave_pointer = true
[hooks]
orchestrator_repos = [\"S:/Code\"]
";
    Config::parse(text, "retired").unwrap();
    assert_eq!(
        retired_paths(text),
        ["backlog", "hooks.orchestrator_repos"],
        "the table is named once"
    );
}

#[test]
fn a_backlog_table_with_the_refine_keys_or_empty_loads_as_retired() {
    for text in [
        "[machine]\n[backlog]\nstale_days = 3\nrefine = false\nrefine_days = 9\n",
        "[machine]\n[backlog]\n",
    ] {
        Config::parse(text, "retired").unwrap();
        assert_eq!(retired_paths(text), ["backlog"], "{text}");
    }
}

#[test]
fn removed_settings_load_and_are_named_as_retired() {
    let text = format!(
        "{}
[leads]
max_parts = 3
[reviews]
unsettled_timeout_min = 0
unsettled_fallback = \"accept\"
",
        fixture("config.toml")
            .replacen(
                "[machine]",
                "[machine]
max_workers = 10
idle_overflow = 2
notify_ntfy = \"https://ntfy.sh/x\"",
                1,
            )
            .replacen(
                "[project.work-service]",
                "[project.work-service]
max_workers = 3",
                1,
            )
    );
    Config::parse(&text, "dead keys").unwrap();
    let retired = retired_paths(&text);
    for key in [
        "machine.max_workers",
        "machine.idle_overflow",
        "machine.notify_ntfy",
        "project.work-service.max_workers",
        "leads.max_parts",
        "reviews.unsettled_timeout_min",
        "reviews.unsettled_fallback",
    ] {
        assert!(retired.contains(&key.to_owned()), "{key}: {retired:?}");
    }
}

#[test]
fn every_retired_key_path_is_stripped_before_parsing_and_reported() {
    let base = fixture("config.toml");
    assert!(retired_paths(&base).is_empty(), "the fixture is current");
    for entry in headwork_core::config::RETIRED_KEYS
        .iter()
        .chain(headwork_core::config::TUNING_KEYS)
    {
        let concrete = entry.path.replace('*', "me-sim");
        let (section, key) = concrete.rsplit_once('.').unwrap_or((entry.path, "file"));
        let header = if section.starts_with("project.") {
            "[project.me-sim]".to_owned()
        } else {
            format!("[{section}]")
        };
        let key = if key == "me-sim" { "file" } else { key };
        let value = if key.ends_with("writable") {
            "[]"
        } else if key == "file" {
            "\"x\""
        } else {
            "1"
        };
        let text = if base.contains(&header) {
            base.replacen(
                &header,
                &format!(
                    "{header}
{key} = {value}"
                ),
                1,
            )
        } else {
            format!(
                "{base}
{header}
{key} = {value}
"
            )
        };
        let (_, hits) = Config::parse_reporting(&text, "test")
            .map_err(|error| format!("{}: {error}", entry.path))
            .unwrap();
        assert_eq!(hits.len(), 1, "{}: {hits:?}", entry.path);
        assert_eq!(hits[0].since, entry.since, "{}", entry.path);
        assert_eq!(hits[0].replacement.is_some(), entry.replacement.is_some());
    }
}

#[test]
fn a_config_with_long_jobs_loads_with_one_warning() {
    let text = "[machine]
[project.me-sim]
main = \"/m\"
long_jobs = [\"scripts/train.sh\"]
";
    Config::parse(text, "old").unwrap();
    assert_eq!(retired_paths(text), ["project.me-sim.long_jobs"]);
}

#[test]
fn a_config_with_a_done_check_table_still_loads_and_no_longer_counts_its_kinds() {
    let text = "[machine]
[project.me-sim]
main = \"/m\"
[project.me-sim.done_check]
kinds = [\"video\"]
command = [\"me-studio\", \"pipeline-ack\"]
";
    let config = Config::parse(text, "old").unwrap();
    assert_eq!(retired_paths(text), ["project.me-sim.done_check"]);
    let kinds: Vec<_> = config
        .lint()
        .into_iter()
        .filter(|found| found.id == "kinds-known")
        .collect();
    assert!(!format!("{kinds:?}").contains("video"), "{kinds:?}");
}

#[test]
fn a_config_naming_a_deleted_rule_and_its_keys_still_loads() {
    let text = "[watch]
growth_limit_gb_per_min = 1
file_limit_gb = 20
roots = [\"{temp}\"]
[watch.retell_after_h_by_rule]
runaway = 1
";
    let (config, hits) = Config::parse_reporting(text, "old").unwrap();
    assert!(config.watch.retell_after_h_by_rule.is_empty(), "stripped");
    assert_eq!(hits.len(), 4, "{hits:?}");
}

#[test]
fn unknown_keys_are_refused() {
    let error = Config::parse("[machine]\nmax_kids = 3\n", "typo").unwrap_err();
    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
}

#[test]
fn bad_project_names_are_refused() {
    let text = format!("{}\n[project.Me_Sim]\nmain = \"x\"\n", "[machine]");
    assert!(
        matches!(Config::parse(&text, "name"), Err(ConfigError::Parse { .. })),
        "uppercase project name"
    );
}

#[test]
fn gates_refuse_a_zero_count_and_unknown_keys() {
    for text in [
        "[gates]
cpu = 0
",
        "[gates]
slots = 3
",
    ] {
        let full = format!(
            "[machine]
{text}"
        );
        assert!(Config::parse(&full, "gates").is_err(), "{text}");
    }
}

#[test]
fn unknown_placeholders_are_refused() {
    let text = fixture("config.toml").replace("{main}-{slug}", "{main}-{name}");
    let error = Config::parse(&text, "template").unwrap_err();
    assert!(matches!(error, ConfigError::Template { .. }), "{error}");
    assert_eq!(
        check_template("a {slug} b {branch}"),
        Ok(()),
        "known placeholders"
    );
    assert_eq!(
        check_template("{oops"),
        Err(TemplateProblem::Unclosed),
        "unclosed brace"
    );
}

#[test]
fn repositories_must_be_owner_slash_name() {
    let text = fixture("config.toml").replace("\"acme/service\"", "\"service\"");
    let error = Config::parse(&text, "repo").unwrap_err();
    assert!(matches!(error, ConfigError::BadRepo { .. }), "{error}");
}

#[test]
fn user_only_is_the_union_of_every_project() {
    assert_eq!(
        machine().all_user_only(),
        [
            "me-studio publish",
            "scripts/publish-now.sh",
            "scripts/publish.sh",
            "scripts/release.sh",
            "scripts/reupload.sh",
            "scripts/studio-publish.sh",
        ],
        "sorted, each once"
    );
}

#[test]
fn home_expands_only_a_leading_tilde() {
    let home = Path::new("/home/me");
    assert_eq!(
        expand_home("~/work/service", home),
        home.join("work/service"),
        "tilde"
    );
    assert_eq!(
        expand_home("S:/Code", home),
        Path::new("S:/Code"),
        "absolute path unchanged"
    );
}

#[test]
fn task_templates_expand() {
    let vars = TaskVars {
        slug: "sand",
        branch: "sand",
        main: "S:/Code/me-sim/me-sim",
        worktree: "",
    };
    assert_eq!(
        vars.expand("{main}-{slug}").unwrap(),
        "S:/Code/me-sim/me-sim-sand",
        "path"
    );
    assert_eq!(
        vars.expand("scripts/worktree.sh new {slug}").unwrap(),
        "scripts/worktree.sh new sand",
        "command"
    );
    assert_eq!(
        vars.expand("{out}/x"),
        Err(TemplateProblem::Unknown("out".to_owned())),
        "a task has no out"
    );
    assert_eq!(
        vars.expand("{slug"),
        Err(TemplateProblem::Unclosed),
        "unclosed"
    );
}

#[test]
fn machine_shell_and_host_bin_are_optional() {
    let config = Config::parse(
        "[machine]\nshell = \"C:/Program Files/Git/bin/bash.exe\"\n",
        "shell",
    )
    .unwrap();
    assert_eq!(
        config.machine.shell.as_deref(),
        Some("C:/Program Files/Git/bin/bash.exe"),
        "shell"
    );
    assert_eq!(config.machine.host_bin, None, "host_bin");
}

#[test]
fn zellij_sessions_default_to_one_per_task_and_take_project() {
    let plain = Config::parse("[machine]\n", "plain").unwrap();
    assert_eq!(
        plain.machine.zellij_sessions,
        ZellijSessions::Task,
        "the default keeps a session per task"
    );
    let project = Config::parse("[machine]\nzellij_sessions = \"project\"\n", "project").unwrap();
    assert_eq!(
        project.machine.zellij_sessions,
        ZellijSessions::Project,
        "project"
    );
    assert!(
        Config::parse("[machine]\nzellij_sessions = \"tab\"\n", "bad").is_err(),
        "an unknown word is refused"
    );
}

#[test]
fn layout_takes_a_mode_and_a_pane_count() {
    let config = Config::parse(
        "[machine]\n\n[layout]\nmode = \"tabs\"\npanes = 2\n",
        "layout",
    )
    .unwrap();
    assert_eq!(config.layout.mode, LayoutMode::Tabs, "tabs");
    assert_eq!(config.layout.panes.get(), 2, "two panes");
    let config = Config::parse(
        "[machine]

[layout]
mode = \"workspaces\"
",
        "layout",
    )
    .unwrap();
    assert_eq!(config.layout.mode, LayoutMode::Workspaces, "workspaces");
    for bad in ["mode = \"grid\"", "panes = 0", "columns = 2"] {
        let text = format!("[machine]\n\n[layout]\n{bad}\n");
        assert!(Config::parse(&text, "layout").is_err(), "{bad} is refused");
    }
}

#[test]
fn retired_enforce_rules_and_enforce_are_ignored_and_reported() {
    use headwork_core::RuleId;
    let listed =
        "[machine]\n[hooks]\nenforce_rules = [\"worker-edit-outside\", \"no-such-rule\"]\n";
    assert_eq!(
        retired_paths(listed),
        vec!["hooks.enforce_rules".to_owned()],
        "reported once"
    );
    let config = Config::parse(listed, "t").unwrap();
    assert_eq!(
        config.hooks.enforces(RuleId::WorkerEditOutside),
        RuleId::WorkerEditOutside.mode() == headwork_core::vocabulary::RuleMode::Enforce,
        "a listed rule keeps its mode in code"
    );
    assert!(
        !config.hooks.enforces(RuleId::WorkerBacklogCli),
        "an unlisted rule keeps its mode in code"
    );
    assert!(
        config.hooks.enforces(RuleId::UserOnly),
        "enforced by its mode in code"
    );
    let all = "[machine]\n[hooks]\nenforce = true\n";
    assert_eq!(
        retired_paths(all),
        vec!["hooks.enforce".to_owned()],
        "reported once"
    );
    let all = Config::parse(all, "t").unwrap();
    assert!(
        !all.hooks.enforces(RuleId::WorkerBacklogCli),
        "the retired switch forces no rule"
    );
}

#[test]
fn extra_writable_paths_name_their_task_kinds() {
    let config = machine();
    let me_sim = config.project(&project("me-sim")).unwrap();
    let paths: Vec<&str> = me_sim
        .extra_writable
        .iter()
        .map(|grant| grant.path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "S:/Code/notes/handoff-car-training.md",
            "S:/Code/notes/night-results"
        ],
        "in order"
    );
    assert!(
        me_sim
            .extra_writable
            .iter()
            .all(|grant| grant.applies_to("car-training")),
        "car-training"
    );
    assert!(
        !me_sim
            .extra_writable
            .iter()
            .any(|grant| grant.applies_to("task")),
        "not other kinds"
    );
    let studio = config.project(&project("me-studio")).unwrap();
    assert!(studio.extra_writable.is_empty(), "none by default");
    assert!(
        config.hooks.brief_writable.is_empty(),
        "no brief roots by default"
    );
    let every = fixture("config.toml").replace(", kinds = [\"car-training\"] }", " }");
    let every = Config::parse(&every, "every").unwrap();
    let every = every.project(&project("me-sim")).unwrap();
    assert_eq!(every.extra_writable.len(), 2, "both entries");
    assert!(
        every
            .extra_writable
            .iter()
            .all(|grant| grant.applies_to("task")),
        "no kinds: every task"
    );
    let unknown = fixture("config.toml").replace("kinds = [\"car-training\"]", "kind = \"x\"");
    assert!(
        Config::parse(&unknown, "unknown").is_err(),
        "unknown keys refused"
    );
}

#[test]
fn an_exploration_runs_opus_and_other_kinds_sonnet() {
    let plain = Config::parse(
        "[machine]
",
        "explore",
    )
    .unwrap();
    assert_eq!(plain.models.for_kind("explore"), Model::Opus, "built-in");
    assert_eq!(plain.models.for_kind("task"), Model::Sonnet);
}

#[test]
fn the_machine_keys_that_are_gone_are_stripped_with_a_warning() {
    let text = "[machine]
remote_control = false
rules_dir = \"~/rules\"
resume_after_crash = \"never\"
[models]
default = \"haiku\"
allowed = [\"haiku\"]
[project.demo]
main = \"/x\"
worktree_new = \"builtin\"
worktree_remove = \"builtin\"
worktree_path = \"/x-{slug}\"
deliver = \"pr\"
merge = \"human\"
remote_control = true
models.allowed = [\"haiku\"]
";
    let mut paths = retired_paths(text);
    paths.sort();
    assert_eq!(
        paths,
        [
            "machine.remote_control",
            "machine.resume_after_crash",
            "machine.rules_dir",
            "models",
            "project.demo.models",
            "project.demo.remote_control"
        ],
        "retired keys"
    );
    let config = Config::parse(text, "gone").unwrap();
    assert_eq!(
        config.models.default,
        Model::Sonnet,
        "the model default is fixed"
    );
    assert_eq!(config.models.allowed, Model::ALL, "every model is allowed");
}

#[test]
fn the_parts_of_an_exploration_take_sonnet() {
    let plain = Config::parse(
        "[machine]
",
        "parts",
    )
    .unwrap();
    assert_eq!(plain.models.for_part("explore"), Some(Model::Sonnet));
    assert_eq!(
        plain.models.for_part("task"),
        None,
        "other leads keep the default"
    );
}

const ONLY_MACHINE: &str = "[machine]\n";

#[test]
fn tuning_values_are_constants_taken_from_the_defaults() {
    let config = Config::parse(ONLY_MACHINE, "minimal").unwrap();
    assert_eq!(
        (
            config.watch.disk_warn_gb,
            config.watch.disk_stop_gb,
            config.watch.ask_remind_min
        ),
        (15, 5, 120),
        "watch"
    );
    assert_eq!(config.hooks.push_settle_ms, 2000, "push settle");
    assert!(
        config.hooks.push_settle_ms <= headwork_core::config::PUSH_SETTLE_MS_MAX,
        "below the hook timeout"
    );
    assert_eq!(config.epics.max_parallel, 3, "epic parallel");
    assert!(
        config
            .epics
            .kinds
            .iter()
            .any(|kind| kind == headwork_core::config::EXPLORE_KIND),
        "epics start explore"
    );
    assert_eq!(
        (config.digest.finding_hours, config.digest.push_hour),
        (3, 9),
        "digest"
    );
    assert_eq!(config.gates.count(GateClass::Cpu).get(), 3, "cpu");
    assert_eq!(config.gates.count(GateClass::Gpu).get(), 2, "gpu");
    assert_eq!(config.usage.keep_days, 90, "usage");
    assert_eq!(config.update.poll_min, 15, "update");
    assert_eq!(config.update.project, project("headwork"), "update project");
    assert_eq!(config.leads.part_title, "{part}", "part title");
    let facts = TitleFacts {
        name: "me-sim-cars",
        slug: "cars",
        shown: "cars",
        role: "worker",
        model: "opus",
        effort: Some("high"),
        title: "",
    };
    assert_eq!(config.layout.title_for(&facts), "cars", "pane title");
}

#[test]
fn a_tuning_key_in_a_config_is_ignored_and_named_as_retired() {
    let text = format!(
        "{ONLY_MACHINE}[watch]\nstuck_after_min = 99\nask_remind_min = 9\n\
         [hooks]\npush_settle_ms = 9999\n[reviews]\nconnect_within_min = 0\n\
         [epics]\nmax_parallel = 1\n[digest]\npush_hour = 30\n[gates]\ncpu = 4\nheld_long_min = 1\n[items]\nmax_running = 0\n\
         [leads]\npart_title = \"{{bogus}}\"\n[update]\npoll_min = 0\n[usage]\nkeep_days = 1\n"
    );
    let (config, hits) = Config::parse_reporting(&text, "t").unwrap();
    assert_eq!(config.watch.ask_remind_min, 120, "default stays");
    assert_eq!(config.hooks.push_settle_ms, 2000, "default stays");
    assert_eq!(config.epics.max_parallel, 3, "default stays");
    assert_eq!(config.gates.cpu.get(), 4, "gates.cpu is still a key");
    assert_eq!(config.gates.held_long_min, 45, "default stays");
    let keys: Vec<_> = hits.iter().map(|hit| hit.key.as_str()).collect();
    for key in [
        "watch.stuck_after_min",
        "hooks.push_settle_ms",
        "reviews.connect_within_min",
        "epics",
        "digest",
        "gates.held_long_min",
        "items",
        "leads.part_title",
        "update.poll_min",
        "usage.keep_days",
    ] {
        assert!(keys.contains(&key), "{key}: {keys:?}");
    }
}

#[test]
fn the_gate_counts_are_keys_that_refuse_zero_and_unknown_keys() {
    let config = Config::parse(&format!("{ONLY_MACHINE}[gates]\ncpu = 4\ngpu = 1\n"), "g").unwrap();
    assert_eq!(
        (config.gates.cpu.get(), config.gates.gpu.get()),
        (4, 1),
        "counts"
    );
    for bad in ["cpu = 0", "slots = 3"] {
        assert!(
            Config::parse(&format!("{ONLY_MACHINE}[gates]\n{bad}\n"), "g").is_err(),
            "{bad}"
        );
    }
}

#[test]
fn the_retired_night_table_is_stripped_and_named() {
    let text = format!(
        "{ONLY_MACHINE}[night]
from_hour = 22
until_hour = 6
max_running = 0
"
    );
    let (_, hits) = Config::parse_reporting(&text, "n").unwrap();
    let keys: Vec<_> = hits.iter().map(|hit| hit.key.as_str()).collect();
    assert!(keys.contains(&"night"), "{keys:?}");
}

#[test]
fn an_update_that_is_on_needs_the_headwork_project_with_a_repository() {
    let on = |repos: &str| {
        format!(
            "{ONLY_MACHINE}[update]\nenabled = true\n[project.headwork]\nmain = \"~/headwork\"\nworktree_new = \"builtin\"\n\
             worktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"human\"\n\
             allowed_repos = [{repos}]\n"
        )
    };
    let config = Config::parse(&on("\"Ivan091/headwork\""), "on").unwrap();
    assert_eq!(
        config
            .update_repo()
            .map(headwork_core::config::Repo::as_str),
        Some("Ivan091/headwork"),
        "the project's repository"
    );
    let error = Config::parse(&on(""), "no repo")
        .unwrap()
        .check_update_repo()
        .unwrap_err();
    assert!(matches!(error, ConfigError::UpdateRepo(_)), "{error}");
    let error = Config::parse(
        &format!("{ONLY_MACHINE}[update]\nenabled = true\n"),
        "no project",
    )
    .unwrap_err();
    assert!(matches!(error, ConfigError::UpdateProject(_)), "{error}");
    assert_eq!(
        Config::parse(ONLY_MACHINE, "off").unwrap().update_repo(),
        None,
        "off needs nothing"
    );
}

#[test]
fn usage_prices_parse_and_bad_ones_are_refused() {
    let text =
        format!("{ONLY_MACHINE}\n[usage.prices.\"claude-opus\"]\ninput = 15.0\noutput = 75\n");
    let config = Config::parse(&text, "prices").unwrap();
    assert!(
        Config::parse(ONLY_MACHINE, "none")
            .unwrap()
            .usage
            .prices
            .is_empty(),
        "none by default"
    );
    let opus = config.usage.price_for("claude-opus-5-5").unwrap();
    assert_eq!(opus.input.micros(), 15_000_000, "input");
    assert_eq!(opus.output.micros(), 75_000_000, "an integer price");
    assert_eq!(opus.cache_read.micros(), 0, "unset is zero");
    assert!(
        Config::parse(&text.replace("input = 15.0", "input = -1.0"), "negative").is_err(),
        "a negative price"
    );
    assert!(
        Config::parse(&text.replace("input = 15.0", "inptu = 15.0"), "typo").is_err(),
        "an unknown key"
    );
}

#[test]
fn a_project_with_only_main_takes_the_rest_from_the_repository() {
    use headwork_core::config::{Detected, Repo};
    let text = format!("{ONLY_MACHINE}[project.demo]\nmain = \"/x/demo\"\n");
    let mut config = Config::parse(&text, "bare").unwrap();
    let demo = config.projects.get_mut(&project("demo")).unwrap();
    assert_eq!(demo.explicit, Vec::<String>::new());
    let droppable = demo.apply_detected(&Detected {
        ship_script: true,
        worktree_script: true,
        origin: Repo::from_remote("git@github.com:Ivan091/demo.git"),
        is_headwork: true,
    });
    assert_eq!(droppable, Vec::<&str>::new());
    assert_eq!(
        demo.deliver,
        Delivery::Command("scripts/ship.sh".to_owned())
    );
    assert_eq!(
        demo.worktree_new,
        WorktreeCommand::Command("scripts/worktree.sh new {slug}".to_owned())
    );
    assert_eq!(demo.merge, MergePolicy::Deliver);
    assert_eq!(demo.worktree_path, "{main}-{slug}");
    assert_eq!(
        demo.allowed_repos
            .iter()
            .map(Repo::as_str)
            .collect::<Vec<_>>(),
        ["Ivan091/demo"]
    );
    assert!(demo.install);
}

#[test]
fn explicit_project_keys_win_and_the_equal_ones_are_listed_as_droppable() {
    use headwork_core::config::{Detected, Repo};
    let text = format!(
        "{ONLY_MACHINE}[project.demo]\nmain = \"/x/demo\"\ndeliver = \"pr\"\nmerge = \"human\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         allowed_repos = [\"Other/fork\"]\nworktree_new = \"builtin\"\n"
    );
    let mut config = Config::parse(&text, "explicit").unwrap();
    let demo = config.projects.get_mut(&project("demo")).unwrap();
    let droppable = demo.apply_detected(&Detected {
        origin: Repo::from_remote("https://github.com/Ivan091/demo"),
        ..Detected::default()
    });
    assert_eq!(droppable, ["worktree_new", "worktree_path", "deliver"]);
    assert_eq!(demo.merge, MergePolicy::Human);
    assert_eq!(demo.allowed_repos[0].as_str(), "Other/fork");
}

#[test]
fn a_remote_url_names_its_repository() {
    use headwork_core::config::Repo;
    for url in [
        "git@github.com:Ivan091/demo.git",
        "https://github.com/Ivan091/demo.git",
        "ssh://git@github.com/Ivan091/demo/",
    ] {
        assert_eq!(
            Repo::from_remote(url).as_ref().map(Repo::as_str),
            Some("Ivan091/demo"),
            "{url}"
        );
    }
    assert!(Repo::from_remote("nonsense").is_none());
}

#[test]
fn rule_modes_in_code_keep_the_users_open_decisions_logging() {
    use headwork_core::RuleId;
    use headwork_core::vocabulary::RuleMode;
    assert_eq!(
        RuleId::WorkerBacklogCli.mode(),
        RuleMode::Log,
        "the user has not decided"
    );
    let enforced = RuleId::ALL
        .iter()
        .filter(|rule| rule.mode() == RuleMode::Enforce)
        .count();
    assert_eq!(
        enforced, 46,
        "the rules the machine already enforced, the console and desk rules, the PR comment delivery, the close after done, \
         the proposals ask and options, the merged-not-done stop, the raw PR reply, the claude without its plugin, \
         the Opus subagent without a reason, the session link in a commit or pull request, the raw release dispatch, \
         a loop's merge past its wait, a worker's PowerShell, and the six of #856: an edit outside, a commit on the default \
         branch, a soft reset onto a moving ref, the two merge asks, Fable, the force push, and the three folder write rules"
    );
}

const fn rename_entry() -> headwork_core::config::RetiredKey {
    headwork_core::config::RetiredKey {
        path: "old_section",
        since: "rename-test",
        replacement: Some("backlog"),
    }
}

#[test]
fn a_renamed_key_moves_its_value_to_the_new_key() {
    let mut table: toml::Table = "[old_section]\nfile = \"x\"\n".parse().unwrap();
    let hits = headwork_core::config::strip_entries(&mut table, &[rename_entry()]);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(!table.contains_key("old_section"), "the old key is gone");
    assert_eq!(
        table["backlog"]["file"].as_str(),
        Some("x"),
        "the value moved"
    );
}

#[test]
fn a_renamed_key_never_overrides_the_current_one() {
    let mut table: toml::Table = "[old_section]\nfile = \"old\"\n[backlog]\nfile = \"new\"\n"
        .parse()
        .unwrap();
    headwork_core::config::strip_entries(&mut table, &[rename_entry()]);
    assert!(!table.contains_key("old_section"), "the old key is gone");
    assert_eq!(
        table["backlog"]["file"].as_str(),
        Some("new"),
        "the current value wins"
    );
}

#[test]
fn the_tick_interval_defaults_to_five_minutes_and_stays_in_range() {
    let config = Config::parse(ONLY_MACHINE, "t").unwrap();
    assert_eq!(config.tick.every_s, 300, "default");
    let set = Config::parse(&format!("{ONLY_MACHINE}[tick]\nevery_s = 60\n"), "t").unwrap();
    assert_eq!(set.tick.every_s, 60, "set");
    for bad in [0, 9, 86_401] {
        let text = format!("{ONLY_MACHINE}[tick]\nevery_s = {bad}\n");
        assert!(Config::parse(&text, "t").is_err(), "{bad} is refused");
    }
    assert!(
        Config::parse(&format!("{ONLY_MACHINE}[tick]\nevery = 60\n"), "t").is_err(),
        "an unknown key is refused"
    );
}

#[test]
fn the_fast_interval_defaults_to_a_minute_and_stays_in_range() {
    let config = Config::parse(ONLY_MACHINE, "t").unwrap();
    assert_eq!(config.tick.fast_s, 60, "default");
    let set = Config::parse(&format!("{ONLY_MACHINE}[tick]\nfast_s = 30\n"), "t").unwrap();
    assert_eq!(set.tick.fast_s, 30, "set");
    for bad in [0, 9, 86_401] {
        let text = format!("{ONLY_MACHINE}[tick]\nfast_s = {bad}\n");
        assert!(Config::parse(&text, "t").is_err(), "{bad} is refused");
    }
}

#[test]
fn the_console_section_defaults_to_haiku_at_medium_and_reads_both_keys() {
    let plain = Config::parse("[machine]\n", "plain").unwrap();
    assert_eq!(plain.console.model, Model::Haiku);
    assert_eq!(plain.console.effort, headwork_core::Effort::Medium);
    let set = Config::parse(
        "[machine]\n[console]\nmodel = \"opus\"\neffort = \"high\"\n",
        "set",
    )
    .unwrap();
    assert_eq!(set.console.model, Model::Opus);
    assert_eq!(set.console.effort, headwork_core::Effort::High);
}

#[test]
fn the_console_section_rejects_a_bad_model_effort_or_key() {
    for body in ["model = \"gpt\"", "effort = \"extreme\"", "tools = \"all\""] {
        let text = format!("[machine]\n[console]\n{body}\n");
        assert!(Config::parse(&text, "bad").is_err(), "{body}");
    }
}

#[test]
fn the_desk_section_defaults_to_opus_at_high_and_reads_both_keys() {
    let plain = Config::parse("[machine]\n", "plain").unwrap();
    assert_eq!(plain.desk.model, Model::Opus);
    assert_eq!(plain.desk.effort, headwork_core::Effort::High);
    let set = Config::parse(
        "[machine]\n[desk]\nmodel = \"sonnet\"\neffort = \"low\"\n",
        "set",
    )
    .unwrap();
    assert_eq!(set.desk.model, Model::Sonnet);
    assert_eq!(set.desk.effort, headwork_core::Effort::Low);
}

#[test]
fn the_desk_section_rejects_a_bad_model_effort_or_key() {
    for body in ["model = \"gpt\"", "effort = \"extreme\"", "tools = \"all\""] {
        let text = format!("[machine]\n[desk]\n{body}\n");
        assert!(Config::parse(&text, "bad").is_err(), "{body}");
    }
}

type Row = (&'static str, headwork_core::config_lint::LintStatus, String);

fn base() -> Config {
    Config::parse("[machine]\n", "lint").unwrap()
}

fn with_project(config: &mut Config, extra: &str) {
    let text = format!("[machine]\n[project.p]\nmain = \"/m\"\n{extra}\n");
    config.projects = Config::parse(&text, "lint").unwrap().projects;
}

fn rows(config: &Config, id: &str) -> Vec<Row> {
    config
        .lint()
        .into_iter()
        .filter(|found| found.id == id)
        .map(|found| (found.id, found.status, found.key))
        .collect()
}

#[test]
fn an_empty_allowed_list_allows_every_model_to_a_project() {
    let mut config = base();
    with_project(&mut config, "");
    let project = config.project(&project("p")).unwrap().clone();
    config.models.allowed = Vec::new();
    assert_eq!(
        config.allowed_models(&project),
        Model::ALL.to_vec(),
        "empty means all"
    );
    config.models.allowed = vec![Model::Sonnet];
    assert_eq!(
        config.allowed_models(&project),
        vec![Model::Sonnet],
        "a list is kept"
    );
}

#[test]
fn lint_models_allowed_table() {
    use headwork_core::config_lint::LintStatus::Fail;
    type Edit = fn(&mut Config);
    let table: [(&str, Edit, Vec<&str>); 6] = [
        ("defaults", |_| {}, vec![]),
        (
            "empty allowed",
            |c| {
                c.models.allowed = vec![];
                c.models.default = Model::Opus;
            },
            vec![],
        ),
        (
            "default outside",
            |c| {
                c.models.allowed = vec![Model::Sonnet, Model::Haiku];
                c.models.default = Model::Opus;
            },
            vec!["models.default"],
        ),
        (
            "by_kind outside",
            |c| {
                c.models.allowed = vec![Model::Sonnet, Model::Haiku];
                c.models.by_kind.insert("silent".to_owned(), Model::Opus);
            },
            vec!["models.by_kind.silent"],
        ),
        (
            "lead model outside",
            |c| {
                c.models.allowed = vec![Model::Sonnet, Model::Haiku];
                c.reviews.lead_model = Model::Opus;
            },
            vec!["reviews.lead_model"],
        ),
        (
            "console model outside",
            |c| {
                c.models.allowed = vec![Model::Sonnet, Model::Haiku];
                c.console.model = Model::Opus;
            },
            vec!["console.model"],
        ),
    ];
    for (name, edit, expected) in table {
        let mut config = base();
        edit(&mut config);
        let expected: Vec<Row> = expected
            .into_iter()
            .map(|key| ("models-allowed", Fail, key.to_owned()))
            .collect();
        assert_eq!(rows(&config, "models-allowed"), expected, "{name}");
    }
}

#[test]
fn lint_kinds_known_table() {
    use headwork_core::config_lint::LintStatus::{Fail, Warn};
    type Edit = fn(&mut Config);
    type Expect = Vec<(headwork_core::config_lint::LintStatus, &'static str)>;
    let table: [(&str, Edit, Expect); 8] = [
        ("defaults", |_| {}, vec![]),
        (
            "a lone misspelling",
            |c| with_project(c, "main_only = [\"relaese\"]"),
            vec![(Warn, "project.p.main_only")],
        ),
        (
            "a custom kind named twice",
            |c| {
                with_project(c, "main_only = [\"publish\"]");
                c.dispatch.start_now_kinds.push("publish".to_owned());
            },
            vec![],
        ),
        (
            "epics without explore",
            |c| c.epics.kinds = vec!["code".to_owned()],
            vec![(Fail, "epics.kinds")],
        ),
        (
            "no start now kind",
            |c| c.dispatch.start_now_kinds = vec![],
            vec![
                (Warn, "dispatch.start_now_kinds"),
                (Warn, "dispatch.planned_start"),
            ],
        ),
        (
            "no start now kind and planned ideas",
            |c| {
                c.dispatch.start_now_kinds = vec![];
                c.dispatch.planned_start = PlannedStart::Idea;
            },
            vec![(Warn, "dispatch.start_now_kinds")],
        ),
        (
            "extra writable for every kind",
            |c| with_project(c, "extra_writable = [{ path = \"/n\" }]"),
            vec![(Warn, "project.p.extra_writable[0].kinds")],
        ),
        (
            "an unknown flow key",
            |c| {
                c.reviews
                    .flows
                    .insert("weird".to_owned(), "code".to_owned());
            },
            vec![(Warn, "reviews.flows")],
        ),
    ];
    for (name, edit, expected) in table {
        let mut config = base();
        edit(&mut config);
        let expected: Vec<Row> = expected
            .into_iter()
            .map(|(status, key)| ("kinds-known", status, key.to_owned()))
            .collect();
        assert_eq!(rows(&config, "kinds-known"), expected, "{name}");
    }
}

#[test]
fn lint_user_only_scope_table() {
    use headwork_core::config_lint::LintStatus::Warn;
    let table = [
        ("scripts", "user_only = [\"scripts/publish.sh\"]", vec![]),
        (
            "a command with arguments",
            "user_only = [\"cargo publish\"]",
            vec![],
        ),
        (
            "bare git",
            "user_only = [\"git\"]",
            vec![("user-only-scope", Warn, "project.p.user_only".to_owned())],
        ),
        (
            "bare cargo",
            "user_only = [\"cargo\"]",
            vec![("user-only-scope", Warn, "project.p.user_only".to_owned())],
        ),
    ];
    for (name, line, expected) in table {
        let mut config = base();
        with_project(&mut config, line);
        assert_eq!(rows(&config, "user-only-scope"), expected, "{name}");
    }
}

#[test]
fn an_exception_that_narrows_no_reserved_command_is_a_finding() {
    use headwork_core::config_lint::LintStatus::Warn;
    let found = vec![(
        "user-only-except",
        Warn,
        "project.p.user_only_except".to_owned(),
    )];
    let table = [
        ("a read-only verb", "pubtool publish list", vec![]),
        ("another program", "othertool list", found.clone()),
        ("the whole command", "pubtool publish", found),
    ];
    for (name, entry, expected) in table {
        let mut config = base();
        with_project(
            &mut config,
            &format!("user_only = [\"pubtool publish\"]\nuser_only_except = [\"{entry}\"]"),
        );
        assert_eq!(config.all_user_only_except(), [entry], "{name}");
        assert_eq!(rows(&config, "user-only-except"), expected, "{name}");
    }
}

#[test]
fn the_fixture_configuration_lints_clean_of_failures() {
    let failing: Vec<_> = machine()
        .lint()
        .into_iter()
        .filter(|found| found.status == headwork_core::config_lint::LintStatus::Fail)
        .collect();
    assert!(failing.is_empty(), "{failing:?}");
}

const fn facts(title: &str) -> TitleFacts<'_> {
    TitleFacts {
        name: "p-s",
        slug: "s",
        shown: "p-s-shown",
        role: "worker",
        model: "opus",
        effort: None,
        title,
    }
}

#[test]
fn the_title_placeholder_is_the_items_title_and_empty_without_one() {
    let layout = headwork_core::config::LayoutConfig {
        title: "{name}: {title}".to_owned(),
        ..Default::default()
    };
    assert_eq!(layout.title_for(&facts("Web UI")), "p-s: Web UI");
    assert_eq!(layout.title_for(&facts("")), "p-s: ");
    let leads = headwork_core::config::LeadsConfig {
        part_title: "{part} {title}".to_owned(),
        ..Default::default()
    };
    assert_eq!(leads.title_for("a", &facts("T")), "a T");
    assert_eq!(
        headwork_core::config::LayoutConfig::default().title_for(&facts("T")),
        "p-s-shown",
        "the default title is the shown name"
    );
}

#[test]
fn an_items_title_is_inserted_as_is_even_when_it_names_a_placeholder() {
    let layout = headwork_core::config::LayoutConfig {
        title: "{title}".to_owned(),
        ..Default::default()
    };
    assert_eq!(
        layout.title_for(&facts("fix {name} and {slug}")),
        "fix {name} and {slug}"
    );
}

#[test]
fn the_slug_and_shown_placeholders_fill_in_layout_and_part_titles() {
    let layout = headwork_core::config::LayoutConfig {
        title: "{slug}|{shown}|{name}|{effort}".to_owned(),
        ..Default::default()
    };
    assert_eq!(layout.title_for(&facts("")), "s|p-s-shown|p-s|?");
    let leads = headwork_core::config::LeadsConfig {
        part_title: "{part}:{slug}:{shown}".to_owned(),
        ..Default::default()
    };
    assert_eq!(leads.title_for("x", &facts("")), "x:s:p-s-shown");
}

#[test]
fn planned_start_defaults_to_go_parses_idea_and_refuses_another_word() {
    assert_eq!(machine().dispatch.planned_start, PlannedStart::Go);
    let text = |value: &str| {
        format!(
            "{}\n[dispatch]\nplanned_start = \"{value}\"\n",
            fixture("config.toml")
        )
    };
    let config = Config::parse(&text("idea"), "config.toml").unwrap();
    assert_eq!(config.dispatch.planned_start, PlannedStart::Idea);
    assert!(Config::parse(&text("now"), "config.toml").is_err());
}

#[test]
fn the_default_config_is_what_an_empty_file_parses_to() {
    assert_eq!(Config::default(), Config::parse("", "empty").unwrap());
}

#[test]
fn require_projects_refuses_a_config_with_none_and_passes_one_with_some() {
    let error = Config::default().require_projects().unwrap_err();
    assert!(matches!(error, ConfigError::NoProjects), "{error}");
    assert!(
        error
            .to_string()
            .contains("no projects: register one with `headwork project add")
    );
    machine().require_projects().unwrap();
}

#[test]
fn the_agent_prefixes_default_to_agent_and_refuse_an_empty_string() {
    let config = Config::parse(ONLY_MACHINE, "t").unwrap();
    assert_eq!(config.pr_comments.agent_prefixes, ["agent:"]);
    let set = Config::parse(
        &format!("{ONLY_MACHINE}[pr_comments]\nagent_prefixes = [\"hw:\", \"bot,\"]\n"),
        "t",
    )
    .unwrap();
    assert_eq!(set.pr_comments.agent_prefixes, ["hw:", "bot,"]);
    let none = Config::parse(
        &format!("{ONLY_MACHINE}[pr_comments]\nagent_prefixes = []\n"),
        "t",
    )
    .unwrap();
    assert!(
        none.pr_comments.agent_prefixes.is_empty(),
        "only the marker then"
    );
    let empty = Config::parse(
        &format!("{ONLY_MACHINE}[pr_comments]\nagent_prefixes = [\"agent:\", \"\"]\n"),
        "t",
    );
    assert!(empty.is_err(), "an empty prefix is refused");
}

#[test]
fn zellij_sessions_take_one_and_the_sidebar_is_off_by_default() {
    let plain = Config::parse("[machine]\n", "plain").unwrap();
    assert!(!plain.machine.zellij_sidebar, "the sidebar is opt-in");
    let one = Config::parse(
        "[machine]\nzellij_sessions = \"one\"\nzellij_sidebar = true\n",
        "one",
    )
    .unwrap();
    assert_eq!(one.machine.zellij_sessions, ZellijSessions::One);
    assert_eq!(ZellijSessions::One.as_str(), "one");
    assert!(one.machine.zellij_sidebar);
}
