//! Config parsing and validation against the fixtures in `tests/fixtures`.

#![expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]

use std::path::Path;

use headwork_core::config::{
    ConfigError, Delivery, HostKind, ParkPolicy, PushMode, TaskVars, TemplateProblem,
    WorktreeCommand, check_template, expand_home, takes_integration,
};
use headwork_core::gate::GateClass;
use headwork_core::lifecycle::MergePolicy;
use headwork_core::{Config, LayoutMode, Model, ProjectName, ProjectOverlay};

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
fn each_host_names_the_variable_that_tells_a_program_its_surface() {
    for (host, var) in [
        (HostKind::Wmux, "WMUX_SURFACE_ID"),
        (HostKind::Cmux, "CMUX_SURFACE_ID"),
    ] {
        assert_eq!(host.surface_var(), var, "{host:?}");
    }
}

#[test]
fn fixture_parses_with_all_three_projects() {
    let config = machine();
    assert_eq!(config.machine.host, HostKind::Wmux, "host");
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
    assert!(
        !config.allowed_models(work).contains(&Model::Fable),
        "no Fable at work"
    );
}

#[test]
fn defaults_fill_a_minimal_config() {
    let config = Config::parse("[machine]\nhost = \"cmux\"\n", "minimal").unwrap();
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
fn renamed_keys_load_as_their_new_spelling_and_are_named() {
    let text = format!(
        "{}
[hooks]
root_writable = [\"~/old\"]
[todo]
file = \"S:/x/backlog.md\"
",
        fixture("config.toml")
    );
    let config = Config::parse(&text, "old keys").unwrap();
    assert_eq!(
        config.hooks.orchestrator_writable,
        ["~/old"],
        "hooks.root_writable"
    );
    assert_eq!(
        config.backlog.file.as_deref(),
        Some("S:/x/backlog.md"),
        "todo.file"
    );
    assert_eq!(
        retired_paths(&text),
        ["hooks.root_writable", "todo"],
        "every old key"
    );
    assert!(
        retired_paths(&fixture("config.toml")).is_empty(),
        "the fixture is current"
    );
}

#[test]
fn a_renamed_key_never_overrides_the_current_one() {
    let text = "[machine]
host = \"wmux\"
[todo]
file = \"S:/x/todo.md\"
[backlog]
file = \"S:/x/backlog.md\"
";
    let config = Config::parse(text, "both").unwrap();
    assert_eq!(config.backlog.file.as_deref(), Some("S:/x/backlog.md"));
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
max_children = 7
idle_overflow = 2
notify_ntfy = \"https://ntfy.sh/x\"",
                1,
            )
            .replacen(
                "[project.work-service]",
                "[project.work-service]
max_workers = 3
max_children = 2",
                1,
            )
    );
    Config::parse(&text, "dead keys").unwrap();
    let retired = retired_paths(&text);
    for key in [
        "machine.max_workers",
        "machine.max_children",
        "machine.idle_overflow",
        "machine.notify_ntfy",
        "project.work-service.max_workers",
        "project.work-service.max_children",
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
        } else if key == "heavy_gate" || key == "file" {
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
fn heavy_keys_are_ignored_and_named_as_retired() {
    let text = format!(
        "{}
[project.extra]
main = \"S:/x\"
heavy_slots = 2
heavy_gate = \"scripts/heavy.sh\"
",
        fixture("config.toml").replace(
            "[project.me-sim]",
            "[project.me-sim]
heavy_slots = 1"
        )
    );
    Config::parse(
        &fixture("config.toml").replace(
            "[project.me-sim]",
            "[project.me-sim]
heavy_slots = 1",
        ),
        "test",
    )
    .unwrap();
    let retired = retired_paths(&text);
    for key in [
        "project.me-sim.heavy_slots",
        "project.extra.heavy_slots",
        "project.extra.heavy_gate",
    ] {
        assert!(retired.contains(&key.to_owned()), "{key}: {retired:?}");
    }
    assert!(retired_paths("not [toml").is_empty(), "unparsable text");
}

#[test]
fn unknown_keys_are_refused() {
    let error = Config::parse("[machine]\nhost = \"wmux\"\nmax_kids = 3\n", "typo").unwrap_err();
    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
}

#[test]
fn bad_project_names_are_refused() {
    let text = format!(
        "{}\n[project.Me_Sim]\nmain = \"x\"\n",
        "[machine]\nhost = \"wmux\""
    );
    assert!(
        matches!(Config::parse(&text, "name"), Err(ConfigError::Parse { .. })),
        "uppercase project name"
    );
}

#[test]
fn project_may_not_widen_models() {
    let text = fixture("config.toml").replace(
        "allowed = [\"haiku\", \"sonnet\", \"opus\", \"fable\"]",
        "allowed = [\"haiku\", \"sonnet\", \"opus\"]",
    );
    let text = text.replace(
        "models.allowed = [\"haiku\", \"sonnet\", \"opus\"]",
        "models.allowed = [\"fable\"]",
    );
    let error = Config::parse(&text, "widen").unwrap_err();
    assert!(
        matches!(
            error,
            ConfigError::ProjectWidensModels {
                model: Model::Fable,
                ..
            }
        ),
        "project widens to Fable: {error}"
    );
}

#[test]
fn default_model_must_be_allowed() {
    let text =
        "[machine]\nhost = \"wmux\"\n[models]\ndefault = \"fable\"\nallowed = [\"sonnet\"]\n";
    let error = Config::parse(text, "default").unwrap_err();
    assert!(
        matches!(error, ConfigError::DefaultModelNotAllowed(Model::Fable)),
        "{error}"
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
host = \"wmux\"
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
fn overlay_adds_commands() {
    let overlay = ProjectOverlay::parse(&fixture("me-sim.headwork.toml"), "overlay").unwrap();
    let me_sim = machine()
        .project(&project("me-sim"))
        .unwrap()
        .clone()
        .with_overlay(overlay);
    assert!(
        me_sim
            .long_jobs
            .iter()
            .any(|job| job == "scripts/night-render.sh"),
        "long job added"
    );
    assert!(
        me_sim
            .user_only
            .iter()
            .any(|command| command == "scripts/upload-short.sh"),
        "user-only added"
    );
    assert!(
        me_sim
            .user_only
            .iter()
            .any(|command| command == "scripts/publish.sh"),
        "machine entries stay"
    );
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
fn overlay_may_not_widen() {
    let error = ProjectOverlay::parse(&fixture("widening.headwork.toml"), "overlay").unwrap_err();
    assert!(
        matches!(&error, ConfigError::OverlayKey { key, .. } if key == "allowed_repos"),
        "{error}"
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
        base: None,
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
        "[machine]\nhost = \"wmux\"\nshell = \"C:/Program Files/Git/bin/bash.exe\"\n",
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
fn layout_takes_a_mode_and_a_pane_count() {
    let config = Config::parse(
        "[machine]\nhost = \"wmux\"\n\n[layout]\nmode = \"tabs\"\npanes = 2\n",
        "layout",
    )
    .unwrap();
    assert_eq!(config.layout.mode, LayoutMode::Tabs, "tabs");
    assert_eq!(config.layout.panes.get(), 2, "two panes");
    let config = Config::parse(
        "[machine]
host = \"wmux\"

[layout]
mode = \"workspaces\"
",
        "layout",
    )
    .unwrap();
    assert_eq!(config.layout.mode, LayoutMode::Workspaces, "workspaces");
    for bad in ["mode = \"grid\"", "panes = 0", "columns = 2"] {
        let text = format!("[machine]\nhost = \"wmux\"\n\n[layout]\n{bad}\n");
        assert!(Config::parse(&text, "layout").is_err(), "{bad} is refused");
    }
}

#[test]
fn enforce_rules_name_known_rules_and_enforce_only_those() {
    use headwork_core::RuleId;
    let listed = "[machine]\nhost = \"wmux\"\n[hooks]\nenforce_rules = [\"stop-unfinished\", \"child-fable\"]\n";
    let config = Config::parse(listed, "t").unwrap();
    assert!(config.hooks.enforces(RuleId::StopUnfinished), "listed");
    assert!(config.hooks.enforces(RuleId::WorkerFable), "old spelling");
    assert!(
        !config.hooks.enforces(RuleId::UserOnly),
        "unlisted stays shadow"
    );
    let all = Config::parse("[machine]\nhost = \"wmux\"\n[hooks]\nenforce = true\n", "t").unwrap();
    assert!(
        all.hooks.enforces(RuleId::UserOnly),
        "enforce covers every rule"
    );
    assert!(
        !machine().hooks.enforces(RuleId::UserOnly),
        "default is shadow"
    );
    assert!(machine().hooks.enforce_rules.is_empty(), "default is empty");
    assert!(
        machine().hooks.enforces(RuleId::WorkerHookCli),
        "worker-hook-cli always blocks"
    );
    let unknown = Config::parse(
        "[machine]\nhost = \"wmux\"\n[hooks]\nenforce_rules = [\"no-such-rule\"]\n",
        "t",
    );
    assert!(unknown.is_err(), "unknown id");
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
fn an_exploration_runs_opus_unless_the_config_says_otherwise() {
    let plain = Config::parse(
        "[machine]
host = \"cmux\"
",
        "explore",
    )
    .unwrap();
    assert_eq!(plain.models.for_kind("explore"), Model::Opus, "built-in");
    assert_eq!(plain.models.for_kind("task"), Model::Sonnet);
    let text = "[machine]
host = \"cmux\"
[models.by_kind]
explore = \"sonnet\"
";
    let config = Config::parse(text, "explore").unwrap();
    assert_eq!(
        config.models.for_kind("explore"),
        Model::Sonnet,
        "configured wins"
    );
}

#[test]
fn an_exploration_falls_back_to_the_default_when_opus_is_not_allowed() {
    let text = "[machine]
host = \"cmux\"
[models]
default = \"haiku\"
allowed = [\"haiku\", \"sonnet\"]
";
    let config = Config::parse(text, "restricted").unwrap();
    assert_eq!(
        config.models.for_kind("explore"),
        Model::Haiku,
        "Opus is not allowed"
    );
    let with_kind = format!(
        "{text}[models.by_kind]
explore = \"sonnet\"
"
    );
    let config = Config::parse(&with_kind, "restricted").unwrap();
    assert_eq!(
        config.models.for_kind("explore"),
        Model::Sonnet,
        "configured wins"
    );
}

#[test]
fn the_parts_of_an_exploration_take_sonnet_only_when_it_is_allowed() {
    let plain = Config::parse(
        "[machine]
host = \"cmux\"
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
    let text = "[machine]
host = \"cmux\"
[models]
default = \"haiku\"
allowed = [\"haiku\", \"opus\"]
";
    let restricted = Config::parse(text, "parts").unwrap();
    assert_eq!(
        restricted.models.for_part("explore"),
        None,
        "Sonnet is not allowed"
    );
}

#[test]
fn a_kind_takes_its_own_default_model() {
    let text = "[machine]\nhost = \"cmux\"\n[models]\ndefault = \"sonnet\"\n[models.by_kind]\ncar-training = \"haiku\"\n";
    let config = Config::parse(text, "kinds").unwrap();
    assert_eq!(
        config.models.for_kind("car-training"),
        Model::Haiku,
        "listed kind"
    );
    assert_eq!(
        config.models.for_kind("task"),
        Model::Sonnet,
        "unlisted kind"
    );
}

#[test]
fn a_project_takes_integration_with_the_builtin_command_or_a_base_template() {
    let mut me_sim = machine().project(&project("me-sim")).unwrap().clone();
    me_sim.worktree_new = WorktreeCommand::Builtin;
    assert!(takes_integration(&me_sim), "builtin");
    me_sim.worktree_new =
        WorktreeCommand::Command("scripts/worktree.sh new {slug} {base}".to_owned());
    assert!(takes_integration(&me_sim), "a template with base");
    me_sim.worktree_new = WorktreeCommand::Command("scripts/worktree.sh new {slug}".to_owned());
    assert!(!takes_integration(&me_sim), "a template without base");
}

#[test]
fn the_migrations_folder_is_a_project_key_an_overlay_fills_only_when_unset() {
    let mut me_sim = machine().project(&project("me-sim")).unwrap().clone();
    assert_eq!(me_sim.migrations, None, "unset by default");
    let overlay =
        ProjectOverlay::parse("migrations = \"crates/store/migrations\"\n", "overlay").unwrap();
    let filled = me_sim.clone().with_overlay(overlay.clone());
    assert_eq!(
        filled.migrations.as_deref(),
        Some("crates/store/migrations"),
        "the overlay fills an unset folder"
    );
    me_sim.migrations = Some("db/migrations".to_owned());
    assert_eq!(
        me_sim.with_overlay(overlay).migrations.as_deref(),
        Some("db/migrations"),
        "the machine's folder stays"
    );
}

#[test]
fn base_expands_to_the_task_base_or_head() {
    let vars = TaskVars {
        slug: "sand",
        branch: "sand",
        main: "S:/Code/me-sim/me-sim",
        worktree: "",
        base: None,
    };
    assert_eq!(
        vars.expand("new {slug} {base}").unwrap(),
        "new sand HEAD",
        "no base"
    );
    let based = TaskVars {
        base: Some("origin/epic-7-sand"),
        ..vars
    };
    assert_eq!(
        based.expand("new {slug} {base}").unwrap(),
        "new sand origin/epic-7-sand",
        "a base"
    );
}

const ONLY_MACHINE: &str = "[machine]\nhost = \"wmux\"\n";

#[test]
fn tuning_values_are_constants_taken_from_the_defaults() {
    let config = Config::parse(ONLY_MACHINE, "minimal").unwrap();
    assert_eq!(
        (
            config.watch.disk_warn_gb,
            config.watch.disk_stop_gb,
            config.watch.stuck_after_min
        ),
        (15, 5, 30),
        "watch"
    );
    assert_eq!(config.hooks.push_settle_ms, 2000, "push settle");
    assert!(
        config.hooks.push_settle_ms <= headwork_core::config::PUSH_SETTLE_MS_MAX,
        "below the hook timeout"
    );
    assert_eq!(config.reviews.connect_within_min, 10, "review connect");
    assert_eq!(config.epics.max_parallel, 3, "epic parallel");
    assert!(
        config
            .epics
            .kinds
            .iter()
            .any(|kind| kind == headwork_core::config::EXPLORE_KIND),
        "epics start explore"
    );
    assert!(
        matches!(config.epics.integration_review, 1 | 2),
        "integration review"
    );
    assert_eq!(
        (config.digest.finding_hours, config.digest.push_hour),
        (3, 9),
        "digest"
    );
    assert_eq!(config.gates.count(GateClass::Cpu).get(), 3, "cpu");
    assert_eq!(config.gates.count(GateClass::Gpu).get(), 2, "gpu");
    assert_eq!(config.night.max_running, 3, "night");
    assert_eq!(config.usage.keep_days, 90, "usage");
    assert_eq!(config.update.poll_min, 15, "update");
    assert_eq!(config.update.project, project("headwork"), "update project");
    assert_eq!(config.leads.part_title, "{part}", "part title");
    assert_eq!(
        config
            .layout
            .title_for("me-sim-cars", "worker", "opus", Some("high")),
        "me-sim-cars",
        "pane title"
    );
}

#[test]
fn a_tuning_key_in_a_config_is_ignored_and_named_as_retired() {
    let text = format!(
        "{ONLY_MACHINE}[watch]\nstuck_after_min = 99\n[hooks]\npush_settle_ms = 9999\n[reviews]\nconnect_within_min = 0\n\
         [epics]\nmax_parallel = 1\n[digest]\npush_hour = 30\n[gates]\ncpu = 4\nheld_long_min = 1\n[night]\nmax_running = 0\n\
         [leads]\npart_title = \"{{bogus}}\"\n[update]\npoll_min = 0\n[usage]\nkeep_days = 1\n"
    );
    let (config, hits) = Config::parse_reporting(&text, "t").unwrap();
    assert_eq!(config.watch.stuck_after_min, 30, "default stays");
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
        "night.max_running",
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
fn night_hours_are_keys_and_a_bad_hour_is_refused() {
    let config = Config::parse(
        &format!("{ONLY_MACHINE}[night]\nfrom_hour = 22\nuntil_hour = 6\n"),
        "n",
    )
    .unwrap();
    assert_eq!(
        (config.night.from_hour, config.night.until_hour),
        (22, 6),
        "set"
    );
    for (line, key, hour) in [
        ("from_hour = 24", "from_hour", 24),
        ("until_hour = 25", "until_hour", 25),
    ] {
        let bad = format!("{ONLY_MACHINE}[night]\n{line}\n");
        assert!(
            matches!(
                Config::parse(&bad, "bad").unwrap_err(),
                ConfigError::NightHour { key: k, hour: h } if k == key && h == hour
            ),
            "{line}"
        );
    }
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
        migrations: Some("db/migrations".to_owned()),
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
    assert_eq!(demo.migrations.as_deref(), Some("db/migrations"));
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
