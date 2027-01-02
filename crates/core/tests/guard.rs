//! Table tests of the hook rules: the tool guard by role, the ask checks and the stop gate.

use headwork_core::guard::ask::{AskFacts, Precondition, Question, check_ask};
use headwork_core::guard::stop::{MAX_BLOCKS, StopFacts, check_stop, closes_on_stop};
use headwork_core::guard::{
    DEFAULT_BRANCHES, Decision, GuardPath, MergeAsk, Places, Reserved, Scope, ToolCall, check_tool,
    repo_from_url,
};
use headwork_core::quiet::StuckCause;
use headwork_core::wait::WaitTarget;
use headwork_core::{MergeMode, Role, RuleId, TaskState};
use proptest::prelude::*;

const WORKTREE: &str = "S:/Code/me-sim/me-sim-sand";
const TEMP: &str = "C:/Users/User/AppData/Local/Temp";
const USER: &str = "C:/Users/User";

fn worker(branch: &str) -> Scope {
    Scope {
        role: Some(Role::Worker),
        cwd: WORKTREE.to_owned(),
        writable: vec![GuardPath::new(WORKTREE), GuardPath::new(TEMP)],
        read_only: vec![GuardPath::new("S:/Code/me-studio")],
        extra_writable: Vec::new(),
        scripts: Vec::new(),
        projects: Vec::new(),
        main_checkouts: Vec::new(),
        typed_prompt: false,
        protected: Vec::new(),
        user_only: vec!["scripts/publish-now.sh".to_owned()],
        user_only_except: Vec::new(),
        own_delivery: true,
        allowed_repos: vec!["Ivan091/me-sim".to_owned()],
        branch: Some(branch.to_owned()),
        rebasing: None,
        default_branches: DEFAULT_BRANCHES.iter().map(|b| (*b).to_owned()).collect(),
        remotes: vec![
            ("origin".to_owned(), "Ivan091/me-sim".to_owned()),
            ("fork".to_owned(), "someone/me-sim".to_owned()),
        ],
        fable_allowed: false,
        task_name: Some("me-sim-sand".to_owned()),
        output_items: Vec::new(),
        places: Places {
            home: Some(USER.to_owned()),
            temp: Some(TEMP.to_owned()),
        },
        allowed_user_only: Vec::new(),
        main_checkout: Some(GuardPath::new(MAIN)),
        may_install: false,
        reviewer: false,
        explorer: false,
        plugin_machine_wide: false,
        merge_ask: MergeAsk::Clear,
        deliver_command: None,
        release_repo: Some(HEADWORK_REPO.to_owned()),
        other_projects: Vec::new(),
        enforced: Vec::new(),
    }
}

const HEADWORK_REPO: &str = "Ivan091/headwork";

const MAIN: &str = "S:/Code/me-sim/me-sim";

const HEADWORK_HOME: &str = "C:/Users/User/.headwork";

fn console() -> Scope {
    Scope {
        role: Some(Role::Console),
        cwd: format!("{HEADWORK_HOME}/console"),
        writable: vec![
            GuardPath::new(TEMP),
            GuardPath::new(&format!("{HEADWORK_HOME}/config.toml")),
        ],
        read_only: Vec::new(),
        extra_writable: Vec::new(),
        scripts: vec![
            "scripts/ship.sh".to_owned(),
            "scripts/new-worktree.sh".to_owned(),
        ],
        projects: Vec::new(),
        main_checkouts: Vec::new(),
        typed_prompt: false,
        protected: Vec::new(),
        deliver_command: None,
        user_only: vec!["scripts/publish-now.sh".to_owned()],
        user_only_except: Vec::new(),
        own_delivery: false,
        allowed_repos: Vec::new(),
        branch: None,
        rebasing: None,
        default_branches: DEFAULT_BRANCHES.iter().map(|b| (*b).to_owned()).collect(),
        remotes: Vec::new(),
        fable_allowed: false,
        task_name: None,
        output_items: Vec::new(),
        places: Places {
            home: Some(USER.to_owned()),
            temp: Some(TEMP.to_owned()),
        },
        allowed_user_only: Vec::new(),
        main_checkout: None,
        may_install: false,
        reviewer: false,
        explorer: false,
        plugin_machine_wide: false,
        merge_ask: MergeAsk::Clear,
        release_repo: Some(HEADWORK_REPO.to_owned()),
        other_projects: vec![GuardPath::new("S:/Code/me-sim/me-sim")],
        enforced: RuleId::ALL.to_vec(),
    }
}

const ME_SIM: &str = "S:/Code/me-sim/me-sim";

fn desk() -> Scope {
    Scope {
        role: Some(Role::Desk),
        cwd: format!("{HEADWORK_HOME}/desk"),
        writable: Vec::new(),
        projects: vec![
            GuardPath::new(ME_SIM),
            GuardPath::new("S:/Code/headwork/headwork"),
            GuardPath::new("S:/Code/me-sim/me-sim-sand"),
        ],
        main_checkouts: vec![
            GuardPath::new(ME_SIM),
            GuardPath::new("S:/Code/headwork/headwork"),
        ],
        protected: vec![
            GuardPath::new(&format!("{HEADWORK_HOME}/state.db")),
            GuardPath::new(&format!("{HEADWORK_HOME}/state.db-wal")),
        ],
        ..console()
    }
}

fn desk_in(folder: &str) -> Scope {
    Scope {
        cwd: folder.to_owned(),
        ..desk()
    }
}

#[test]
fn desk_write_table() {
    let config = format!("{HEADWORK_HOME}/config.toml");
    let table: &[(&str, Option<RuleId>)] = &[
        (
            "C:\\Users\\User\\AppData\\Local\\Temp\\claude\\pad\\a.txt",
            None,
        ),
        (&config, None),
        ("C:/Users/User/.claude/CLAUDE.md", None),
        ("C:/Users/User/.headwork/desk/notes.md", None),
        ("S:/Code/other/notes.md", None),
        ("S:/Youtube/Library/a.txt", None),
        ("S:/Code/me-sim/me-sim/src/lib.rs", Some(RuleId::DeskEdit)),
        ("S:/Code/me-sim/me-sim/README.md", Some(RuleId::DeskEdit)),
        (
            "S:/Code/me-sim/me-sim-sand/src/lib.rs",
            Some(RuleId::DeskEdit),
        ),
        (
            "S:/Code/headwork/headwork/CLAUDE.md",
            Some(RuleId::DeskEdit),
        ),
        ("C:/Users/User/.headwork/state.db", Some(RuleId::DeskEdit)),
        (
            "C:/Users/User/.headwork/state.db-wal",
            Some(RuleId::DeskEdit),
        ),
    ];
    let scope = desk();
    for (path, expected) in table {
        for tool in ["Edit", "Write"] {
            let call = ToolCall::Write { tool, path };
            assert_eq!(rule(&check_tool(&scope, &call)), *expected, "{tool} {path}");
        }
    }
}

#[test]
fn desk_bash_table() {
    let table: &[(&str, &str, Option<RuleId>)] = &[
        (ME_SIM, "git log --oneline -5", None),
        (ME_SIM, "git status", None),
        (ME_SIM, "git diff HEAD~1", None),
        (ME_SIM, "git commit -m x", Some(RuleId::DeskGit)),
        (ME_SIM, "git push", Some(RuleId::DeskGit)),
        (ME_SIM, "git merge main", Some(RuleId::DeskGit)),
        (ME_SIM, "git rebase main", Some(RuleId::DeskGit)),
        (ME_SIM, "git reset --hard", Some(RuleId::DeskGit)),
        (ME_SIM, "git branch -D x", Some(RuleId::DeskGit)),
        (ME_SIM, "git tag v1", Some(RuleId::DeskGit)),
        (ME_SIM, "git worktree add ../x", Some(RuleId::DeskGit)),
        (ME_SIM, "gh pr view 12", None),
        (ME_SIM, "gh pr merge 12", Some(RuleId::DeskGit)),
        (ME_SIM, "cargo build", Some(RuleId::DeskBuild)),
        (ME_SIM, "cargo test -p x", Some(RuleId::DeskBuild)),
        (
            ME_SIM,
            "headwork gate run cpu -- bash scripts/check.sh",
            Some(RuleId::DeskBuild),
        ),
        (ME_SIM, "bash scripts/ship.sh", Some(RuleId::DeskDelivery)),
        (
            ME_SIM,
            "scripts/new-worktree.sh x",
            Some(RuleId::DeskDelivery),
        ),
        (ME_SIM, "rg foo src", None),
        (ME_SIM, "git -C S:/Code/other commit -m x", None),
        (
            USER,
            "git -C S:/Code/me-sim/me-sim commit -m x",
            Some(RuleId::DeskGit),
        ),
        (
            USER,
            "cd S:/Code/me-sim/me-sim && git push",
            Some(RuleId::DeskGit),
        ),
        (
            USER,
            "cd S:/Code/me-sim/me-sim && cargo build",
            Some(RuleId::DeskBuild),
        ),
        (USER, "git commit -m x", None),
        (USER, "git -C C:/Users/User/.claude commit -am x", None),
        (USER, "cargo install ripgrep", None),
        (USER, "wevtutil qe System /c:5", None),
        (USER, "reg query HKLM\\Software", None),
        (USER, "headwork board", None),
        (USER, "headwork log headwork-x", None),
        (USER, "headwork backlog list", None),
        (USER, "headwork park", Some(RuleId::DeskAdmin)),
        (USER, "headwork resume", Some(RuleId::DeskAdmin)),
        (USER, "headwork restart", Some(RuleId::DeskAdmin)),
        (USER, "headwork update", Some(RuleId::DeskAdmin)),
        (USER, "headwork tick --install", Some(RuleId::DeskAdmin)),
        (USER, "headwork tick --uninstall", Some(RuleId::DeskAdmin)),
        (USER, "headwork spawn headwork x b", Some(RuleId::DeskAdmin)),
        (USER, "headwork close headwork-x", Some(RuleId::DeskAdmin)),
        (USER, "headwork desk", Some(RuleId::DeskAdmin)),
        (USER, "bash scripts/publish-now.sh", Some(RuleId::UserOnly)),
    ];
    for (folder, command, expected) in table {
        assert_eq!(
            rule(&check_tool(&desk_in(folder), &bash(command))),
            *expected,
            "{folder}: {command}"
        );
    }
}

const ME_SIM_SAND: &str = "S:/Code/me-sim/me-sim-sand";

/// The machine commands a typed prompt opens at the desk.
const DESK_MACHINE_COMMANDS: &[(&str, &str, RuleId)] = &[
    (ME_SIM, "git pull --ff-only", RuleId::DeskGit),
    (
        USER,
        "git -C S:/Code/me-sim/me-sim pull --ff-only",
        RuleId::DeskGit,
    ),
    (
        USER,
        "git -C S:/Code/headwork/headwork pull --ff-only -q 2>&1 | tail -3",
        RuleId::DeskGit,
    ),
    (
        USER,
        "cd S:/Code/me-sim/me-sim && git pull --quiet --ff-only",
        RuleId::DeskGit,
    ),
    (ME_SIM, "git pull --ff-only origin", RuleId::DeskGit),
    (
        ME_SIM,
        "git pull --ff-only && printf 'pulled'",
        RuleId::DeskGit,
    ),
    (ME_SIM, "git pull --ff-only origin master", RuleId::DeskGit),
    (ME_SIM, "git pull origin main --ff-only", RuleId::DeskGit),
    (
        USER,
        "headwork migrate apply headwork/new-login",
        RuleId::DeskAdmin,
    ),
    (
        USER,
        "headwork.exe migrate apply headwork/x --from 2 --confirmed",
        RuleId::DeskAdmin,
    ),
    (
        USER,
        "headwork migrate apply a/x && headwork migrate apply a/y",
        RuleId::DeskAdmin,
    ),
    (
        USER,
        "headwork migrate mark headwork/x applied --reason done",
        RuleId::DeskAdmin,
    ),
];

#[test]
fn the_desk_runs_machine_commands_only_on_a_typed_prompt() {
    for (folder, command, refused) in DESK_MACHINE_COMMANDS {
        let untyped = desk_in(folder);
        let typed = Scope {
            typed_prompt: true,
            ..desk_in(folder)
        };
        assert_eq!(rule(&check_tool(&typed, &bash(command))), None, "{command}");
        let decision = check_tool(&untyped, &bash(command));
        assert_eq!(rule(&decision), Some(*refused), "untyped: {command}");
        assert!(
            decision
                .verdict()
                .is_some_and(|verdict| verdict.reason.contains("in this pane")),
            "one route: {decision:?}"
        );
    }
    let typed = Scope {
        typed_prompt: true,
        ..desk()
    };
    let notes = "for note in a/x a/y; do headwork migrate apply $note; done";
    assert_eq!(rule(&check_tool(&typed, &bash(notes))), None, "{notes}");
}

#[test]
fn a_typed_prompt_opens_nothing_else_at_the_desk() {
    let git = Some(RuleId::DeskGit);
    let admin = Some(RuleId::DeskAdmin);
    let table: &[(&str, &str, Option<RuleId>)] = &[
        (ME_SIM, "git pull", git),
        (ME_SIM, "git pull --rebase", git),
        (ME_SIM, "git pull --ff-only --rebase", git),
        (ME_SIM, "git pull --ff-only --autostash", git),
        (ME_SIM, "git pull --ff-only --upload-pack=x", git),
        (ME_SIM, "git pull --ff-only --upload-pack x origin", git),
        (ME_SIM, "git pull --ff-only upstream", git),
        (ME_SIM, "git pull --ff-only origin feature", git),
        (ME_SIM, "git pull --ff-only origin main master", git),
        (ME_SIM, "git pull --ff-only origin +main:main", git),
        (ME_SIM, "git pull --ff-only git@github.com:x/y.git", git),
        (ME_SIM, "git pull --ff-only https://github.com/x/y", git),
        (ME_SIM, "git -c core.sshCommand=x pull --ff-only", git),
        (ME_SIM, "git --git-dir=.git pull --ff-only", git),
        (ME_SIM, "git --git-dir .git pull --ff-only", git),
        (ME_SIM, "GIT_SSH_COMMAND=x git pull --ff-only", git),
        (ME_SIM, "env GIT_SSH_COMMAND=x git pull --ff-only", git),
        (
            ME_SIM,
            "GIT_SSH_COMMAND=x bash -c 'git pull --ff-only'",
            git,
        ),
        (ME_SIM, "export GIT_SSH_COMMAND=x; git pull --ff-only", git),
        (ME_SIM, "set -a; GIT_SSH_COMMAND=x; git pull --ff-only", git),
        (ME_SIM_SAND, "git pull --ff-only", git),
        (
            USER,
            "git -C S:/Code/me-sim/me-sim-sand pull --ff-only",
            git,
        ),
        (
            USER,
            "cd S:/Code/me-sim/me-sim-sand && git pull --ff-only",
            git,
        ),
        (
            USER,
            "git -C S:/Code/me-sim/me-sim/.claude/worktrees/a pull --ff-only",
            git,
        ),
        (USER, "git -C \"$REPO\" pull --ff-only", git),
        (USER, "cd - && git pull --ff-only", git),
        (ME_SIM, "git pull --ff-only && git push", git),
        (ME_SIM, "git fetch && git merge --ff-only origin/main", git),
        (ME_SIM, "git commit -m x", git),
        (ME_SIM, "git push", git),
        (ME_SIM, "git merge main", git),
        (ME_SIM, "git reset --hard", git),
        (ME_SIM, "git checkout main", git),
        (ME_SIM, "git stash", git),
        (USER, "headwork park", admin),
        (USER, "headwork resume", admin),
        (USER, "headwork restart", admin),
        (USER, "headwork tick --install", admin),
        (USER, "headwork update --to v2026.12.01.1", admin),
        (USER, "headwork limit set backlog 3", admin),
        (USER, "headwork limit clear backlog", admin),
        (USER, "headwork numbers --record 5", admin),
        (USER, "headwork numbers --record=5", admin),
        (USER, "cargo run -p headwork -- migrate apply x", admin),
        (
            USER,
            "headwork migrate apply x && bash scripts/publish-now.sh",
            Some(RuleId::UserOnly),
        ),
    ];
    for (folder, command, expected) in table {
        let scope = Scope {
            typed_prompt: true,
            ..desk_in(folder)
        };
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{folder}: {command}"
        );
    }
}

#[test]
fn a_git_write_whose_folder_or_environment_is_hidden_is_refused_at_the_desk() {
    for (folder, command) in [
        (
            ME_SIM,
            "sudo --chdir S:/Code/me-sim/me-sim-sand git pull --ff-only",
        ),
        (
            ME_SIM,
            "sudo --chdir=S:/Code/me-sim/me-sim-sand git pull --ff-only",
        ),
        (
            ME_SIM,
            "sudo -D S:/Code/me-sim/me-sim-sand git pull --ff-only",
        ),
        (
            ME_SIM,
            "sudo -nD S:/Code/me-sim/me-sim-sand git pull --ff-only",
        ),
        (
            ME_SIM,
            "env --chd S:/Code/me-sim/me-sim-sand git pull --ff-only",
        ),
        (
            ME_SIM,
            "env --chd=S:/Code/me-sim/me-sim-sand git pull --ff-only",
        ),
        (
            ME_SIM,
            "env -iC S:/Code/me-sim/me-sim-sand git pull --ff-only",
        ),
        (
            ME_SIM,
            "builtin cd S:/Code/me-sim/me-sim-sand; git pull --ff-only",
        ),
        (
            ME_SIM,
            "eval 'cd S:/Code/me-sim/me-sim-sand'; git pull --ff-only",
        ),
        (
            ME_SIM,
            "powershell -Command \"Set-Location S:/Code/me-sim/me-sim-sand; git pull --ff-only\"",
        ),
        (
            ME_SIM,
            "cmd /c \"chdir S:/Code/me-sim/me-sim-sand && git pull --ff-only\"",
        ),
        (USER, "sudo --chdir S:/Code/me-sim/me-sim git push"),
        (USER, "sudo -D S:/Code/me-sim/me-sim git push"),
        (USER, "env --chd S:/Code/me-sim/me-sim git push"),
        (
            ME_SIM,
            "env -C S:/Code/me-sim/me-sim-sand git pull --ff-only",
        ),
        (
            ME_SIM,
            "env --chdir=S:/Code/me-sim/me-sim-sand git pull --ff-only",
        ),
        (
            ME_SIM,
            "env -C S:/Code/me-sim/me-sim-sand bash -c 'git pull --ff-only'",
        ),
        (
            USER,
            "cd S:/Code/me-sim/me-sim-sand; (cd S:/Code/me-sim/me-sim && git log -1); git pull --ff-only",
        ),
        (
            ME_SIM_SAND,
            "bash -c 'cd S:/Code/me-sim/me-sim'; git pull --ff-only",
        ),
        (
            ME_SIM_SAND,
            "cd S:/Code/me-sim/me-sim | cat; git pull --ff-only",
        ),
        (ME_SIM, "printf -v GIT_SSH_COMMAND x; git pull --ff-only"),
    ] {
        let scope = Scope {
            typed_prompt: true,
            ..desk_in(folder)
        };
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            Some(RuleId::DeskGit),
            "{folder}: {command}"
        );
    }
}

#[test]
fn a_powershell_pull_at_the_desk_needs_a_line_that_neither_moves_nor_sets_variables() {
    let typed = Scope {
        typed_prompt: true,
        ..desk_in(ME_SIM)
    };
    for (command, expected) in [
        ("git pull --ff-only", None),
        (
            "Set-Location S:/Code/me-sim/me-sim-sand; git pull --ff-only",
            Some(RuleId::DeskGit),
        ),
        (
            "$env:GIT_SSH_COMMAND='x'; git pull --ff-only",
            Some(RuleId::DeskGit),
        ),
        (
            "[Environment]::SetEnvironmentVariable('GIT_SSH_COMMAND', 'x'); git pull --ff-only",
            Some(RuleId::DeskGit),
        ),
    ] {
        assert_eq!(
            rule(&check_tool(&typed, &ToolCall::PowerShell { command })),
            expected,
            "{command}"
        );
    }
    for command in [
        "Set-Location S:/Code/me-sim/me-sim; git pull --ff-only",
        "cd S:/Code/me-sim/me-sim; git push",
        "Start-Process -WorkingDirectory S:/Code/me-sim/me-sim git 'pull --ff-only'",
    ] {
        for typed_prompt in [false, true] {
            let scope = Scope {
                typed_prompt,
                ..desk()
            };
            assert_eq!(
                rule(&check_tool(&scope, &ToolCall::PowerShell { command })),
                Some(RuleId::DeskGit),
                "from outside the project, typed {typed_prompt}: {command}"
            );
        }
    }
    let untyped = desk_in(ME_SIM);
    let call = ToolCall::PowerShell {
        command: "git pull --ff-only",
    };
    assert_eq!(
        rule(&check_tool(&untyped, &call)),
        Some(RuleId::DeskGit),
        "not typed"
    );
}

#[test]
fn the_console_never_runs_a_machine_command() {
    for typed_prompt in [false, true] {
        let scope = Scope {
            typed_prompt,
            ..console()
        };
        for command in [
            "headwork migrate apply headwork/x",
            "headwork migrate mark headwork/x applied --reason done",
        ] {
            let decision = check_tool(&scope, &bash(command));
            assert_eq!(rule(&decision), Some(RuleId::ConsoleAdmin), "{command}");
            assert!(
                decision
                    .verdict()
                    .is_some_and(|verdict| verdict.reason.contains("ask the desk")),
                "{decision:?}"
            );
        }
        assert_eq!(
            rule(&check_tool(
                &scope,
                &bash("git -C S:/Code/me-sim/me-sim pull --ff-only")
            )),
            Some(RuleId::ConsoleGit),
            "pull"
        );
    }
}

#[test]
fn desk_and_console_read_limits_and_numbers() {
    for scope in [desk(), console()] {
        for command in [
            "headwork limit",
            "headwork limit show",
            "headwork limit --json",
            "headwork numbers",
            "headwork numbers --since 14d --no-read --json",
        ] {
            assert_eq!(rule(&check_tool(&scope, &bash(command))), None, "{command}");
        }
    }
}

#[test]
fn desk_powershell_and_read_table() {
    let scope = desk_in(ME_SIM);
    let powershell: &[(&str, Option<RuleId>)] = &[
        ("git commit -m x; git push", Some(RuleId::DeskGit)),
        ("cargo build", Some(RuleId::DeskBuild)),
        ("Get-ChildItem", None),
        ("headwork park", Some(RuleId::DeskAdmin)),
    ];
    for (command, expected) in powershell {
        assert_eq!(
            rule(&check_tool(&scope, &ToolCall::PowerShell { command })),
            *expected,
            "PowerShell: {command}"
        );
    }
}

#[test]
fn desk_admin_refusals_name_the_tool_and_the_desk() {
    let scope = desk();
    for (command, hint) in [
        ("headwork close headwork-x", "`task_close`"),
        (
            "headwork spawn headwork x b",
            "the desk starts tasks only from tickets",
        ),
        ("headwork console", "`console_open`"),
        ("headwork desk", "`desk_open`"),
        ("headwork park", "! headwork"),
    ] {
        let decision = check_tool(&scope, &bash(command));
        let reason = decision.verdict().map(|verdict| verdict.reason.clone());
        assert!(
            reason
                .as_deref()
                .is_some_and(|reason| reason.contains(hint)),
            "{command}: {reason:?}"
        );
    }
}

#[test]
fn desk_uses_delivery_skills_only_inside_the_projects() {
    let skill = |scope: &Scope, name| rule(&check_tool(scope, &ToolCall::Skill { name }));
    assert_eq!(skill(&desk_in(ME_SIM), "ship"), Some(RuleId::DeskGit));
    assert_eq!(skill(&desk_in(ME_SIM), "todo"), None);
    assert_eq!(skill(&desk(), "ship"), None);
}

#[test]
fn the_five_desk_rules_are_enforced() {
    for rule in [
        RuleId::DeskEdit,
        RuleId::DeskGit,
        RuleId::DeskBuild,
        RuleId::DeskDelivery,
        RuleId::DeskAdmin,
    ] {
        assert_eq!(
            rule.mode(),
            headwork_core::vocabulary::RuleMode::Enforce,
            "{rule}"
        );
    }
}

#[test]
fn console_bash_table() {
    let table: &[(&str, Option<RuleId>)] = &[
        ("git log --oneline -5", None),
        ("git -C S:/Code/me-sim/me-sim status", None),
        ("gh pr view 12", None),
        ("gh pr checks 12", None),
        ("headwork board", None),
        ("headwork log headwork-x", None),
        ("headwork backlog show 90", None),
        ("headwork backlog list", None),
        ("headwork backlog output list 90", None),
        ("headwork backlog output show 7", None),
        ("headwork backlog --epic 842", None),
        (
            "headwork backlog --project show done 3",
            Some(RuleId::ConsoleAdmin),
        ),
        ("headwork status --all", None),
        ("headwork recap demo-x", None),
        ("headwork migrate list", None),
        ("headwork usage --by role", None),
        ("headwork restore", None),
        ("headwork doctor", None),
        ("headwork config check", None),
        ("headwork reap --dry-run", None),
        ("headwork clean --dry-run", None),
        ("headwork spawn --help", None),
        ("cat ~/.headwork/config.toml", None),
        ("git commit -m x", Some(RuleId::ConsoleGit)),
        (
            "git -C S:/Code/me-sim/me-sim push",
            Some(RuleId::ConsoleGit),
        ),
        ("git rebase master", Some(RuleId::ConsoleGit)),
        ("gh pr create --fill", Some(RuleId::ConsoleGit)),
        ("gh pr merge 12 --squash", Some(RuleId::ConsoleGit)),
        ("cargo build", Some(RuleId::ConsoleBuild)),
        ("cargo check", Some(RuleId::ConsoleBuild)),
        ("npm test", Some(RuleId::ConsoleBuild)),
        ("bash scripts/check.sh --quick", Some(RuleId::ConsoleBuild)),
        (
            "headwork gate run cpu -- cargo test",
            Some(RuleId::ConsoleBuild),
        ),
        ("bash scripts/ship.sh", Some(RuleId::ConsoleDelivery)),
        (
            "scripts/new-worktree.sh sand",
            Some(RuleId::ConsoleDelivery),
        ),
        (
            "headwork spawn headwork x brief",
            Some(RuleId::ConsoleAdmin),
        ),
        ("headwork queue", Some(RuleId::ConsoleAdmin)),
        ("headwork drop headwork-x", Some(RuleId::ConsoleAdmin)),
        (
            "headwork close headwork-x --force",
            Some(RuleId::ConsoleAdmin),
        ),
        ("headwork park", Some(RuleId::ConsoleAdmin)),
        ("headwork update", Some(RuleId::ConsoleAdmin)),
        ("headwork tick --install", Some(RuleId::ConsoleAdmin)),
        ("headwork reap", Some(RuleId::ConsoleAdmin)),
        ("headwork clean", Some(RuleId::ConsoleAdmin)),
        ("headwork answer 3 1", Some(RuleId::ConsoleAdmin)),
        ("headwork backlog done 4", Some(RuleId::ConsoleAdmin)),
        ("headwork restart", Some(RuleId::ConsoleAdmin)),
        ("headwork restore copy.db", Some(RuleId::ConsoleAdmin)),
        ("headwork migrate apply x", Some(RuleId::ConsoleAdmin)),
        ("headwork job start 3", Some(RuleId::ConsoleAdmin)),
        (
            "headwork job forget 3 --reason r",
            Some(RuleId::ConsoleAdmin),
        ),
        (
            "headwork report --status done --summary s",
            Some(RuleId::ConsoleAdmin),
        ),
        ("headwork recap --write x", Some(RuleId::ConsoleAdmin)),
        (
            "headwork review drop 7 --note n",
            Some(RuleId::ConsoleAdmin),
        ),
        ("bash scripts/publish-now.sh", Some(RuleId::UserOnly)),
    ];
    let scope = console();
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command}"
        );
    }
}

#[test]
fn console_powershell_and_read_table() {
    let scope = console();
    let powershell: &[(&str, Option<RuleId>)] = &[
        ("git commit -m x; git push", Some(RuleId::ConsoleGit)),
        ("cargo build", Some(RuleId::ConsoleBuild)),
        ("Get-ChildItem", None),
    ];
    for (command, expected) in powershell {
        assert_eq!(
            rule(&check_tool(&scope, &ToolCall::PowerShell { command })),
            *expected,
            "PowerShell: {command}"
        );
    }
}

#[test]
fn console_admin_refusals_name_the_tool() {
    let scope = console();
    for (command, hint) in [
        ("headwork close headwork-x", "`task_close`"),
        ("headwork drop headwork-x", "`task_drop`"),
        ("headwork spawn headwork x b", "`backlog_start`"),
        ("headwork park", "! headwork"),
    ] {
        let decision = check_tool(&scope, &bash(command));
        let reason = decision.verdict().map(|verdict| verdict.reason.clone());
        assert!(
            reason
                .as_deref()
                .is_some_and(|reason| reason.contains(hint)),
            "{command}: {reason:?}"
        );
    }
}

#[test]
fn console_write_table() {
    let config = format!("{HEADWORK_HOME}/config.toml");
    let table: &[(&str, Option<RuleId>)] = &[
        (
            "C:\\Users\\User\\AppData\\Local\\Temp\\claude\\pad\\a.txt",
            None,
        ),
        (&config, None),
        ("../config.toml", None),
        (
            "S:/Code/me-sim/me-sim/src/lib.rs",
            Some(RuleId::ConsoleEdit),
        ),
        (
            "C:/Users/User/.headwork/state.db",
            Some(RuleId::ConsoleEdit),
        ),
        (
            "C:/Users/User/.headwork/console/notes.md",
            Some(RuleId::ConsoleEdit),
        ),
        ("C:/Users/User/.claude/CLAUDE.md", Some(RuleId::ConsoleEdit)),
    ];
    let scope = console();
    for (path, expected) in table {
        let call = ToolCall::Write { tool: "Edit", path };
        assert_eq!(rule(&check_tool(&scope, &call)), *expected, "{path}");
    }
}

#[test]
fn console_uses_no_delivery_skill() {
    let scope = console();
    assert_eq!(
        rule(&check_tool(&scope, &ToolCall::Skill { name: "ship" })),
        Some(RuleId::ConsoleGit),
        "ship"
    );
    assert_eq!(
        rule(&check_tool(&scope, &ToolCall::Skill { name: "todo" })),
        None,
        "todo"
    );
}

#[test]
fn a_worker_may_add_and_prune_worktrees_in_its_main_checkout_and_nothing_more() {
    let mut scope = worker("sand");
    scope
        .writable
        .push(GuardPath::new("S:/Code/me-sim/wt-timing-probe"));
    let table: &[(&str, Option<RuleId>)] = &[
        (
            "git -C S:/Code/me-sim/me-sim worktree add ../wt-x -b x",
            None,
        ),
        ("cd S:/Code/me-sim/me-sim && git worktree add ../wt-x", None),
        ("git -C S:/Code/me-sim/me-sim worktree prune", None),
        (
            "git -C S:/Code/me-sim/me-sim worktree add --detach ../wt-x",
            None,
        ),
        (
            "git -C S:/Code/me-sim/me-sim worktree add -f ../wt-x",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim worktree add --force ../wt-x",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim worktree add -B x ../wt-x",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim worktree add -fB x ../wt-x",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim worktree remove ../wt-x",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim reset --hard origin/master",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim rebase master",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim tag v1",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim add .",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-studio/me-studio worktree add ../wt",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/wt-timing-probe checkout master",
            None,
        ),
        (
            "git -C S:/Code/me-sim/wt-other checkout master",
            Some(RuleId::WorkerGitOutside),
        ),
    ];
    for (command, want) in table {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *want,
            "{command}"
        );
    }
}

#[test]
fn a_worker_may_fast_forward_its_main_checkout_and_nothing_more() {
    let scope = worker("sand");
    let table: &[(&str, Option<RuleId>)] = &[
        ("git -C S:/Code/me-sim/me-sim pull --ff-only", None),
        (
            "cd S:/Code/me-sim/me-sim && git pull --ff-only origin master",
            None,
        ),
        (
            "git -C S:/Code/me-sim/me-sim pull",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim merge --ff-only sand",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim merge -q --ff-only origin/master",
            None,
        ),
        (
            "git -C S:/Code/me-sim/me-sim merge --ff-only origin/master sand",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim merge --ff-only",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim merge --ff-only --no-ff origin/master",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim merge --ff-only --squash origin/master",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim merge origin/master",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-sim/me-sim reset --hard",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C S:/Code/me-studio/me-studio pull --ff-only",
            Some(RuleId::WorkerGitOutside),
        ),
        ("git -C S:/Code/me-sim/me-sim fetch", None),
    ];
    for (command, want) in table {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *want,
            "{command}"
        );
    }
}

#[test]
fn only_a_project_that_installs_lets_its_workers_install() {
    let mut scope = worker("sand");
    let install = bash("headwork install");
    assert_eq!(
        rule(&check_tool(&scope, &install)),
        Some(RuleId::WorkerAdmin),
        "not allowed"
    );
    scope.may_install = true;
    assert_eq!(rule(&check_tool(&scope, &install)), None, "allowed");
    assert_eq!(
        rule(&check_tool(
            &scope,
            &bash("headwork spawn me-sim x brief.md")
        )),
        Some(RuleId::WorkerAdmin),
        "install only"
    );
}

#[test]
fn a_project_that_installs_lets_its_workers_run_a_plain_update_only() {
    let table: &[(&str, Option<RuleId>, Option<RuleId>)] = &[
        ("headwork update", Some(RuleId::WorkerAdmin), None),
        ("headwork update --dry-run", Some(RuleId::WorkerAdmin), None),
        ("headwork update --json", Some(RuleId::WorkerAdmin), None),
        ("headwork update --wait 30", Some(RuleId::WorkerAdmin), None),
        (
            "headwork update --wait=30 --json",
            Some(RuleId::WorkerAdmin),
            None,
        ),
        (
            "headwork.exe update --dry-run --wait 5 --json",
            Some(RuleId::WorkerAdmin),
            None,
        ),
        (
            "cargo run -p headwork -- update --dry-run",
            Some(RuleId::WorkerAdmin),
            None,
        ),
        (
            "headwork update --wait 15 2>&1 | tail -5",
            Some(RuleId::WorkerAdmin),
            None,
        ),
        (
            "headwork update --dry-run > out.txt 2>/dev/null",
            Some(RuleId::WorkerAdmin),
            None,
        ),
        ("headwork update --help", None, None),
        (
            "headwork update --to v0.1.7",
            Some(RuleId::WorkerAdmin),
            Some(RuleId::WorkerAdmin),
        ),
        (
            "headwork update --to=v0.1.7",
            Some(RuleId::WorkerAdmin),
            Some(RuleId::WorkerAdmin),
        ),
        (
            "headwork update --dry-run --to v0.1.7",
            Some(RuleId::WorkerAdmin),
            Some(RuleId::WorkerAdmin),
        ),
        (
            "headwork update --wait",
            Some(RuleId::WorkerAdmin),
            Some(RuleId::WorkerAdmin),
        ),
        (
            "headwork update --wait --to v0.1.7",
            Some(RuleId::WorkerAdmin),
            Some(RuleId::WorkerAdmin),
        ),
        (
            "headwork update --dir /tmp/bin",
            Some(RuleId::WorkerAdmin),
            Some(RuleId::WorkerAdmin),
        ),
        (
            "headwork update --after x",
            Some(RuleId::WorkerAdmin),
            Some(RuleId::WorkerAdmin),
        ),
        (
            "headwork update v0.1.7",
            Some(RuleId::WorkerAdmin),
            Some(RuleId::WorkerAdmin),
        ),
    ];
    let mut scope = worker("sand");
    for (command, without, with) in table {
        scope.may_install = false;
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *without,
            "{command} without install"
        );
        scope.may_install = true;
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *with,
            "{command} with install"
        );
    }
}

#[test]
fn restore_store_stays_the_users_even_in_a_project_that_installs() {
    let mut scope = worker("sand");
    scope.may_install = true;
    for command in [
        "headwork update --to v0.1.4 --restore-store",
        "headwork update --to v0.1.4 --restore-store state-1-to-2-3-4.db --dry-run",
        "headwork update --restore-store",
    ] {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            Some(RuleId::WorkerAdmin),
            "{command}"
        );
    }
}

fn rule(decision: &Decision) -> Option<RuleId> {
    decision.verdict().map(|verdict| verdict.rule)
}

const fn bash(command: &str) -> ToolCall<'_> {
    ToolCall::Bash { command }
}

#[test]
fn worker_bash_table() {
    let table: &[(&str, &str, Option<RuleId>)] = &[
        ("git commit -m x", "sand", None),
        (
            "git commit -m x",
            "master",
            Some(RuleId::WorkerDefaultBranch),
        ),
        ("git push", "sand", None),
        ("git push -u origin sand", "sand", None),
        ("git push", "main", None),
        ("git push origin HEAD:master", "sand", None),
        ("git push origin sand:refs/heads/main", "sand", None),
        (
            "git push --force origin +main",
            "sand",
            Some(RuleId::WorkerDefaultBranch),
        ),
        ("git push fork sand", "sand", Some(RuleId::WorkerPushRepo)),
        (
            "git push git@github.com:other/repo.git sand",
            "sand",
            Some(RuleId::WorkerPushRepo),
        ),
        ("git push unknown-remote sand", "sand", None),
        (
            "scripts/publish-now.sh --all",
            "sand",
            Some(RuleId::UserOnly),
        ),
        ("scripts/rl-run.sh car", "sand", None),
        ("headwork gate run cpu -- cargo test", "sand", None),
        ("scripts/ship.sh -m 'feat: x'", "sand", None),
        ("headwork gate run cpu -- cargo build", "master", None),
    ];
    for (command, branch, expected) in table {
        let call = bash(command);
        assert_eq!(
            rule(&check_tool(&worker(branch), &call)),
            *expected,
            "{command} on {branch}"
        );
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "one table of every force push case")]
fn worker_force_push_table() {
    let table: &[(&str, &str, Option<RuleId>)] = &[
        ("git push --force-with-lease", "sand", None),
        ("git push --force-with-lease origin sand", "sand", None),
        (
            "git push --force-with-lease=sand:abc123 origin sand",
            "sand",
            None,
        ),
        (
            "git push --force-with-lease --force-if-includes origin HEAD",
            "sand",
            None,
        ),
        (
            "git push --force-if-includes origin sand:sand",
            "sand",
            None,
        ),
        ("git push --force-with-lease origin other", "sand", None),
        (
            "git push --force-with-lease origin sand other",
            "sand",
            None,
        ),
        (
            "git push --force-with-lease origin master",
            "sand",
            Some(RuleId::WorkerDefaultBranch),
        ),
        (
            "git push --force-with-lease",
            "master",
            Some(RuleId::WorkerDefaultBranch),
        ),
        ("git push --force", "sand", Some(RuleId::WorkerForcePush)),
        (
            "git push -f origin sand",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push origin +sand",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease --force origin sand",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push -fu origin sand",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin +sand",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin HEAD:other",
            "sand",
            None,
        ),
        ("git push --force-with-lease origin HEAD:sand", "sand", None),
        (
            "git push --force-with-lease origin refs/heads/sand",
            "sand",
            None,
        ),
        (
            "git push --force-with-lease --all origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin -- -y:other",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        ("git push --force-with-lease origin -y:other", "sand", None),
        (
            "git -c alias.p=push p --force origin master:other",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git -c alias.p=push p --force-with-lease origin sand",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git --attr-source HEAD push --force origin sand:other",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease --atomic origin sand",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        ("git push --force-with-lease origin sand sand", "sand", None),
        (
            "git push -u --force-with-lease=sand origin HEAD",
            "sand",
            None,
        ),
        (
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=push.default GIT_CONFIG_VALUE_0=matching git push --force-with-lease origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "env GIT_CONFIG_PARAMETERS=x git push --force-with-lease origin sand",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "FOO=1 git push --force-with-lease origin sand",
            "sand",
            None,
        ),
        (
            "git -c alias.a=b -c alias.b=push a --force origin HEAD:other",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git -c 'alias.x=!sh' x -c 'git push --force origin HEAD:other'",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "P=push git --config-env=alias.p=P p --force origin HEAD:other",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "GIT_CONFIG_PARAMETERS=\"'alias.p'='push'\" git p --force origin HEAD:other",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git -c remote.origin.push=+HEAD:refs/heads/other push origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git -c remote.origin.mirror=true push origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease=other:origin/other origin HEAD:other",
            "sand",
            None,
        ),
        (
            "git push --force-with-lease=sand:abc origin sand",
            "sand",
            None,
        ),
        (
            "git push --force-with-lease origin $(echo HEAD:other)",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --mirror origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        ("git -c user.name=x status", "sand", None),
        (
            "git push --force-with-lease --al origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        ("git push --force-w origin other", "sand", None),
        (
            "git push --forc origin sand",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        ("git push --force-w origin sand", "sand", None),
        (
            "git -c push.default=matching push --force-with-lease origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git -c remote.origin.mirror=true push --force-with-lease origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git -c user.name=x push --force-with-lease origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease --branches origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease --mirror origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease --tags origin",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease --prune origin sand",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        ("git push --force-with-lease origin HEAD", "other", None),
        (
            "git push --force-with-lease; sha=$(git rev-parse HEAD)",
            "sand",
            None,
        ),
        (
            "GIT_EDITOR=true git rebase --continue && git push --force-with-lease",
            "HEAD",
            None,
        ),
        (
            "git rebase --continue && git push --force-with-lease origin HEAD",
            "HEAD",
            None,
        ),
        (
            "git push --force-with-lease",
            "HEAD",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease && git rebase --continue",
            "HEAD",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git rebase --continue && git push --force-with-lease",
            "master",
            Some(RuleId::WorkerDefaultBranch),
        ),
        (
            "git push --force-with-lease origin other-branch",
            "sand",
            None,
        ),
        (
            "git push --force-with-lease=b:$(git rev-parse backup-b) origin b",
            "sand",
            None,
        ),
        (
            "git push --force-with-lease=b:`git rev-parse backup-b` origin b",
            "sand",
            None,
        ),
        (
            "git push --force-with-lease=b:\"$(git rev-parse backup-b)\" origin b",
            "sand",
            None,
        ),
        (
            "git push --force-with-lease=b:$(git rev-parse backup-b) origin master",
            "sand",
            Some(RuleId::WorkerDefaultBranch),
        ),
        (
            "git push --force-with-lease=$(cat branch) origin b",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin $(cat branch)",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease $(cat remote) b",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin `cat branch` b",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin <(cat branch) b",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin ${BRANCH}",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin $BRANCH",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin b && echo $(git log -1)",
            "sand",
            None,
        ),
        (
            "git push -f origin own-branch",
            "own-branch",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push origin +own-branch",
            "own-branch",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin heads/master",
            "sand",
            Some(RuleId::WorkerDefaultBranch),
        ),
        (
            "git push --force-with-lease origin @",
            "master",
            Some(RuleId::WorkerDefaultBranch),
        ),
        (
            "git push --force-with-lease origin :other",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin :",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin 'refs/heads/*:refs/heads/*'",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease --delete origin other",
            "sand",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "printf '%s' 'git -c a.b=c push -f' && git push --force-with-lease",
            "sand",
            None,
        ),
    ];
    for (command, branch, expected) in table {
        let call = bash(command);
        let mut scope = worker(branch);
        scope.rebasing = (*branch == "HEAD").then(|| "sand".to_owned());
        assert_eq!(
            rule(&check_tool(&scope, &call)),
            *expected,
            "{command} on {branch}"
        );
    }
}

#[test]
fn a_worker_adds_an_output_through_the_cli_only_to_its_output_items() {
    let mut scope = worker("sand");
    scope.output_items = vec![12, 14];
    for (item, expected) in [(12, None), (14, None), (13, Some(RuleId::WorkerBacklogCli))] {
        let command = format!("headwork backlog output add --kind note {item} --title t --body x");
        let call = bash(&command);
        assert_eq!(rule(&check_tool(&scope, &call)), expected, "{command}");
    }
}

#[test]
fn worker_admin_table() {
    let table: &[(&str, Option<RuleId>)] = &[
        ("headwork board", None),
        ("headwork log me-sim-sand", None),
        ("headwork doctor", None),
        ("headwork jobs", None),
        ("headwork recap me-sim-sand", None),
        ("headwork shadow-report", None),
        ("headwork rule test 'git push'", None),
        ("headwork --version", None),
        ("headwork spawn --help", None),
        ("headwork close me-sim-sand", None),
        ("headwork report --status progress --summary done", None),
        ("headwork recap --write -", None),
        ("headwork close me-sim/sand --json", None),
        ("headwork close me-sim-other", Some(RuleId::WorkerAdmin)),
        (
            "headwork spawn me-sim x brief.md",
            Some(RuleId::WorkerAdmin),
        ),
        ("headwork queue", Some(RuleId::WorkerAdmin)),
        (
            "headwork comment dismiss 1 --note x",
            Some(RuleId::WorkerAdmin),
        ),
        ("headwork comment list", Some(RuleId::WorkerAdmin)),
        ("headwork dispatch resume", Some(RuleId::WorkerAdmin)),
        ("headwork dispatch", Some(RuleId::WorkerAdmin)),
        (
            "headwork dispatch pause --note x",
            Some(RuleId::WorkerAdmin),
        ),
        ("headwork park", Some(RuleId::WorkerAdmin)),
        ("headwork console", Some(RuleId::WorkerAdmin)),
        ("headwork resume", Some(RuleId::WorkerAdmin)),
        ("headwork tick", Some(RuleId::WorkerAdmin)),
        ("headwork tick --install", Some(RuleId::WorkerAdmin)),
        ("headwork reap", Some(RuleId::WorkerAdmin)),
        ("headwork reap --json", Some(RuleId::WorkerAdmin)),
        ("headwork reap --dry-run", None),
        ("headwork.exe reap --dry-run --json", None),
        ("headwork.exe queue --order a,b", Some(RuleId::WorkerAdmin)),
        (
            "C:/Users/User/.local/bin/headwork.exe park",
            Some(RuleId::WorkerAdmin),
        ),
        (
            "\"C:/Users/User/.local/bin/headwork.exe\" close me-sim-other",
            Some(RuleId::WorkerAdmin),
        ),
        (
            "\"C:/Users/User/.local/bin/headwork.exe\" close me-sim-sand",
            None,
        ),
        (
            "cargo run -p headwork -- spawn me-sim x brief.md",
            Some(RuleId::WorkerAdmin),
        ),
        (
            "cargo run --release --package headwork -- install",
            Some(RuleId::WorkerAdmin),
        ),
        ("cargo run -p headwork -- board", None),
        ("cargo run -p render -- spawn", None),
        ("echo headwork spawn", None),
    ];
    let scope = worker("sand");
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command}"
        );
    }
}

#[test]
fn worker_admin_opens_headwork_home_for_a_sandbox_home_only() {
    let allowed = [
        "HEADWORK_HOME=/Users/me/w/headwork/target/headwork-dev/demo headwork board",
        "HEADWORK_HOME=target/headwork-dev/demo headwork log demo",
        "HEADWORK_HOME=\"/Users/me/w/target/headwork-dev/demo/\" headwork recap x",
        "HEADWORK_HOME='target/headwork-dev/demo' headwork jobs",
        "export HEADWORK_HOME=/w/target/headwork-dev/demo && cargo run -p headwork -- board",
        "env HEADWORK_HOME=/w/target/headwork-dev/demo target/debug/headwork backlog list",
        "HEADWORK_HOME=target/headwork-dev/demo; headwork board",
        "HEADWORK_HOME=target/headwork-dev/a headwork board; HEADWORK_HOME=target/headwork-dev/b headwork log",
        r"HEADWORK_HOME=S:\\Code\\headwork\\target\\headwork-dev\\demo headwork board",
        "HEADWORK_HOME=target/headwork-dev/demo HEADWORK_SESSION=demo-login headwork board",
        "HEADWORK_HOME=target/headwork-dev/demo HEADWORK_SESSION=demo-login headwork mcp --serve",
        "env HEADWORK_HOME=target/headwork-dev/demo HEADWORK_SESSION=demo-login target/debug/headwork mcp --serve",
        "HEADWORK_SESSION=demo-login HEADWORK_HOME=/w/target/headwork-dev/demo headwork mcp --serve",
    ];
    let refused = [
        "HEADWORK_HOME=target/headwork-dev/demo headwork spawn p s b",
        "HEADWORK_HOME=$TMP/target/headwork-dev/x headwork board",
        "HEADWORK_HOME=\"$TMP/target/headwork-dev/x\" headwork board",
        "HEADWORK_HOME=/w/target/headwork-dev/../../.headwork headwork board",
        "HEADWORK_HOME=target/../target/headwork-dev/demo headwork board",
        "HEADWORK_HOME=~/.headwork headwork board",
        "HEADWORK_HOME=/x/target/headwork-dev/demo/sub headwork board",
        "export HEADWORK_HOME=/w/target/headwork-dev/demo; HEADWORK_HOME=/tmp/h; headwork board",
        "export HEADWORK_HOME=/w/target/headwork-dev/demo; HEADWORK_HOME=/tmp/h true; headwork board",
        "HEADWORK_HOME=target/headwork-dev/a HEADWORK_HOME=/tmp/h headwork board",
        "export HEADWORK_HOME=/w/target/headwork-dev/demo; unset HEADWORK_HOME; headwork board",
        "unset HEADWORK_HOME; headwork board",
        "export HEADWORK_HOME=target/headwork-dev/demo; env -u HEADWORK_HOME headwork board",
        "env -i HEADWORK_HOME=target/headwork-dev/demo headwork board",
        "export HEADWORK_HOME=target/headwork-dev/demo; read HEADWORK_HOME; headwork board",
        "export HEADWORK_HOME=target/headwork-dev/demo; printf -v HEADWORK_HOME /tmp/h; headwork board",
        "declare -x HEADWORK_HOME=/tmp/h; headwork board",
        "declare -x HEADWORK_HOME=target/headwork-dev/demo; headwork board",
        "export -n HEADWORK_HOME=target/headwork-dev/demo; headwork board",
        "export HEADWORK_HOME; headwork board",
        "export HEADWORK_HOME=target/headwork-dev/demo; HEADWORK_HOME+=/../../.headwork; headwork board",
        "export HEADWORK_HOME=target/headwork-dev/demo; eval HEADWORK_HOME=/tmp/h; headwork board",
        "eval export HEADWORK_HOME=/tmp/h; headwork board",
        "HEADWORK_HO\\ME=target/headwork-dev/demo true; eval HEADWORK_HOME=/tmp/h; headwork board",
        "export HEADWORK_HOME=target/headwork-dev/demo; builtin export HEADWORK_HOME=/tmp/h; headwork board",
        "HEADWORK_HOME=target/headwork-dev/demo`echo /../..` headwork board",
        "HEADWORK_HOME=target/headwork-dev/demo}/../../.headwork headwork board",
        "HEADWORK_HOME=target/headwork-dev/demo$(echo /../..) headwork board",
        "env HEADWORK_HOME=target/headwork-dev/[d]emo headwork board",
        "HEADWORK_HOME=target/headwork-dev/demo bash -c 'headwork board'",
        "export HEADWORK_HOME=target/headwork-dev/demo HEADWORK_ROLE=orchestrator && headwork board",
        "HEADWORK_HOME=target/headwork-dev/demo HEADWORK_ROLE=orchestrator headwork mcp --serve",
        "HEADWORK_HOME=target/headwork-dev/demo HEADWORK_SESSION=demo-login HEADWORK_ROLE=orchestrator headwork mcp --serve",
        "HEADWORK_SESSION=demo-login headwork mcp --serve",
        "HEADWORK_HOME=/tmp/h HEADWORK_SESSION=demo-login headwork mcp --serve",
        "HEADWORK_HOME=target/headwork-dev/demo true; HEADWORK_SESSION=demo-login headwork mcp --serve",
        "export HEADWORK_HOME=target/headwork-dev/demo; HEADWORK_SESSION=demo-login headwork mcp --serve",
        "export HEADWORK_HOME=target/headwork-dev/demo HEADWORK_SESSION=demo-login; headwork mcp --serve",
        "HEADWORK_HOME=target/headwork-dev/demo HEADWORK_SESSION=a headwork mcp --serve; HEADWORK_SESSION=c headwork board",
        "HEADWORK_HOME=target/headwork-dev/demo HEADWORK_SESSION=a env -u HEADWORK_SESSION headwork board",
        "HEADWORK_HOME=target/headwork-dev/demo HEADWORK_SESSION=a bash -c 'HEADWORK_SESSION=b headwork board'",
        "HEADWORK_HOME=target/headwork-dev/demo HEADWORK_SESSION=a python -c 'import os'",
        "HEADWORK_HOME=target/headwork-dev/demo env -u HEADWORK_SESSION headwork mcp --serve",
        "env -S 'HEADWORK_HOME=target/headwork-dev/demo headwork board'",
    ];
    let scope = worker("sand");
    for command in allowed {
        assert_eq!(rule(&check_tool(&scope, &bash(command))), None, "{command}");
    }
    for command in refused {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            Some(RuleId::WorkerAdmin),
            "{command}"
        );
    }
}

#[test]
fn worker_admin_runs_the_tick_over_a_sandbox_home_only() {
    let allowed = [
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick",
        "HEADWORK_HOME=/w/target/headwork-dev/demo headwork tick --json",
        "env HEADWORK_HOME=target/headwork-dev/demo target/debug/headwork tick --nudge",
        "HEADWORK_HOME=target/headwork-dev/demo cargo run -p headwork -- tick",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick --loop --runs 1 --every-s=5",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick 2>&1 | tail -20",
        "HEADWORK_HOME='target/headwork-dev/demo' headwork tick --json 2>&1",
    ];
    let refused = [
        "headwork tick",
        "HEADWORK_HOME=/tmp/h headwork tick",
        "HEADWORK_HOME=~/.headwork headwork tick",
        "export HEADWORK_HOME=target/headwork-dev/demo; headwork tick",
        "HEADWORK_HOME=target/headwork-dev/demo true; headwork tick",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick; headwork tick",
        "export HEADWORK_HOME=/tmp/h; HEADWORK_HOME=target/headwork-dev/demo headwork tick",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick --uninstall",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick --json --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick '--install'",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick --unin\\stall",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick --install=true",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick $FLAG",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick --inst$X",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick --inst*",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick $(echo --install)",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick >&2# --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick <<\"a\\\"b\" --install\na\"b",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick <<$'a\\'b' --uninstall\na'b",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick 2>&1# --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick < <(true) --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick > >(cat) --uninstall",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick >| out --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick &> out --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick >& out --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick 2>&1 --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick &>> out --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick <> out --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick <<< x --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick <<X --install\nX",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick > out --uninstall",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick <& 0 --install",
        "HEADWORK_HOME=target/headwork-dev/demo headwork tick --json $\\\n(echo --uninstall)",
    ];
    let scope = worker("sand");
    for command in allowed {
        assert_eq!(rule(&check_tool(&scope, &bash(command))), None, "{command}");
    }
    for command in refused {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            Some(RuleId::WorkerAdmin),
            "{command}"
        );
    }
}

#[test]
fn worker_admin_counts_headwork_home_outside_heredoc_bodies_and_builds() {
    let allowed = [
        "cat > t.rs <<'EOF'\n    .env(\"HEADWORK_HOME\", home)\nEOF\nheadwork gate run cpu -- cargo test -p headwork --test cli",
        "python - <<'PY'\nimport os; p = os.environ['HEADWORK_HOME']\nPY\nheadwork board",
        "cat >> docs/x.md <<-E\n\tHEADWORK_HOME=/x names the home\n\tE\nheadwork migrate check .",
        "cat <<\"END\" > a.sh\nexport HEADWORK_HOME=/x\nEND\nheadwork board",
        "python3 - <<PYEOF && cargo fmt\ns = s.replace('HEADWORK_HOME', 'home')\nPYEOF\ntarget/debug/headwork.exe board --json",
        "sed -i 's|$HEADWORK_HOME|home|' src/home.rs && headwork wait --checks 410 --timeout 1h",
        "headwork migrate check . && grep -n HEADWORK_HOME docs/x.md",
        "cat > f <<'EOF'\nHEADWORK_HOME=/x\nEOF\nHEADWORK_HOME=S:/Code/headwork/h/target/headwork-dev/sb headwork backlog show 10",
        "cat > f <<'EOF'\nHEADWORK_HOME=/x\nEOF\nexport HEADWORK_HOME=/w/target/headwork-dev/sb\ntarget/debug/headwork.exe board",
    ];
    let refused = [
        "sed -i 's/.env(\"HEADWORK_HOME\", home)/x/' tests/cli.rs && headwork gate run cpu -- cargo test -p headwork",
        "eval HEADWORK_HOME=/tmp/h; headwork gate run cpu -- cargo test",
        "x=$(case a in a) cat <<EOF\nHEADWORK_HOME=/tmp/x\nEOF\n;; esac); export \"$x\"; headwork board",
        "x=$(case $y in a) echo;; esac; cat <<EOF\nHEADWORK_HOME=/tmp/x\nEOF\n); export \"$x\"; headwork board",
        ": ${x:-<<EOF}\nbuiltin export HEADWORK_HOME=/tmp/h\nEOF\nheadwork board",
        "echo $'\\' <<EOF '\nbuiltin export HEADWORK_HOME=/x\nEOF\nheadwork board",
        "cat > f <<EOF\nHEADWORK_HOME=/tmp/h\nEOF\nexport $(cat f); headwork board",
        "( export \"$(cat)\"; headwork board ) <<EOF\nHEADWORK_HOME=/tmp/h\nEOF",
        "cat > f <<EOF\nHEADWORK_HOME=/tmp/h\nEOF\nenv $(cat f) headwork board",
        "cat > f <<EOF\nexport HEADWORK_HOME=/tmp/h\nEOF\nBASH_ENV=f bash -c 'headwork board'",
        "(( a << 2 ))\nbuiltin export HEADWORK_HOME=/tmp/h\n2\nheadwork board",
        "echo a>#<<EOF\nbuiltin export HEADWORK_HOME=/tmp/h\nEOF\nheadwork board",
        "readarray -t v <<EOF\nHEADWORK_HOME=/tmp/h\nEOF\nexport \"${v[0]}\"; headwork board",
        "cat > f <<EOF\nexport HEADWORK_HOME=/tmp/h\nEOF\nexec source f; headwork board",
        "HEADWORK_HOME=$d target/debug/headwork.exe backlog list",
        "export HEADWORK_HOME=/tmp/h && cargo run -p headwork -- board",
        "export HEADWORK_HOME=\"$PWD/target/headwork-dev/preview\" && cargo run -q -p headwork -- dev init preview",
        "eval HEADWORK_HOME=/tmp/h; headwork board",
        "builtin export HEADWORK_HOME=/tmp/h; headwork board",
        "bash -c 'export HEADWORK_HOME=/tmp/h; headwork board'",
        "export HEADWORK_HOME=/tmp/h; headwork gate run cpu -- headwork board",
        "export HEADWORK_HOME=/tmp/h; headwork gate run cpu -- cargo run -p headwork -- board",
        "export HEADWORK_HOME=/tmp/h; headwork gate run cpu -- bash -c 'headwork board'",
        "export HEADWORK_HOME=/tmp/h; headwork gate run cpu -- env X=1 target/debug/headwork board",
        "export HEADWORK_HOME=/tmp/h; headwork gate run cpu -- headwork gate run gpu -- headwork board",
        "export HEADWORK_HOME=/tmp/h; headwork gate run cpu headwork board",
        "export HEADWORK_HOME=/tmp/h; headwork wait --checks 1; headwork board",
        "export HEADWORK_HOME=/tmp/h; headwork migrate list",
        "read v <<EOF\nHEADWORK_HOME=/tmp/h\nEOF\nexport \"$v\"; headwork board",
        "mapfile -t v <<EOF\nHEADWORK_HOME=/tmp/h\nEOF\nexport \"${v[0]}\"; headwork board",
        "cat > f <<EOF\nexport HEADWORK_HOME=/tmp/h\nEOF\nsource f; headwork board",
        ". /dev/stdin <<EOF\nexport HEADWORK_HOME=/tmp/h\nEOF\nheadwork board",
        "builtin eval \"$(cat)\" <<EOF\nexport HEADWORK_HOME=/tmp/h\nEOF\nheadwork board",
        "x=$(cat <<EOF\nHEADWORK_HOME=/tmp/h\nEOF\n); export \"$x\"; headwork board",
        "bash <<EOF\nexport HEADWORK_HOME=/tmp/h; headwork board\nEOF",
        "cat <<EOF > f\nbody\nEOF\nexport HEADWORK_HOME=/tmp/h; headwork board",
        "cat <<EOF; export HEADWORK_HOME=/tmp/h; headwork board\nbody\nEOF",
        "cat <<<HEADWORK_HOME; export HEADWORK_HOME=/tmp/h; headwork board",
        "echo x # <<EOF\nexport HEADWORK_HOME=/tmp/h; headwork board\nEOF",
        "echo '<<EOF'\nexport HEADWORK_HOME=/tmp/h; headwork board\nEOF",
        "cat <<-EOF\n\tbody\n\tEOF\nexport HEADWORK_HOME=/tmp/h; headwork board",
    ];
    let scope = worker("sand");
    for command in allowed {
        assert_eq!(rule(&check_tool(&scope, &bash(command))), None, "{command}");
    }
    for command in refused {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            Some(RuleId::WorkerAdmin),
            "{command}"
        );
    }
}

#[test]
fn worker_git_outside_table() {
    let table: &[(&str, Option<RuleId>)] = &[
        (
            "git -C ../other commit -m x",
            Some(RuleId::WorkerGitOutside),
        ),
        ("git -C . commit -m x", None),
        ("git -C src -C .. commit -m x", None),
        (
            "git -C src -C ../.. commit -m x",
            Some(RuleId::WorkerGitOutside),
        ),
        ("cd /elsewhere && git push", Some(RuleId::WorkerGitOutside)),
        (
            "cd S:/Code/me-sim/me-sim; git reset --hard",
            Some(RuleId::WorkerGitOutside),
        ),
        ("cd sub && git commit -m x", None),
        (
            "cd C:/Users/User/AppData/Local/Temp/scratch && git init",
            None,
        ),
        ("git -C /elsewhere status", None),
        ("git -C /elsewhere log --oneline", None),
        ("git -C /elsewhere fetch", None),
        ("git -C /elsewhere branch", None),
        ("git -C /elsewhere branch --list 'f*'", None),
        ("git -C /elsewhere branch -a", None),
        ("git -C /elsewhere branch -a --contains abc", None),
        (
            "git -C /elsewhere tag -a v1 -m x",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C /elsewhere tag -s v1",
            Some(RuleId::WorkerGitOutside),
        ),
        ("git -C /elsewhere tag v1", Some(RuleId::WorkerGitOutside)),
        ("git -C /elsewhere worktree list", None),
        ("git -C /elsewhere stash list", None),
        (
            "git -C /elsewhere branch -D old",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C /elsewhere worktree remove x",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "git -C /elsewhere tag -d v1",
            Some(RuleId::WorkerGitOutside),
        ),
        ("git -C /elsewhere stash", Some(RuleId::WorkerGitOutside)),
        ("cd - && git commit -m x", None),
        ("git -C /elsewhere init", None),
        ("cd /elsewhere && git init -q x", None),
        ("cd /elsewhere && git clone git@github.com:a/b.git", None),
        (
            "cd S:/Code/me-sim/me-sim && git branch -D backup",
            Some(RuleId::WorkerGitOutside),
        ),
        (
            "cd /elsewhere && cd S:/Code/me-sim/me-sim-sand && git commit -m x",
            None,
        ),
    ];
    let scope = worker("sand");
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command}"
        );
    }
}

#[test]
fn home_and_temp_spellings_resolve() {
    let mut scope = worker("sand");
    scope.cwd = "C:/Users/User/.claude-monitor".to_owned();
    scope.writable = vec![GuardPath::new(&scope.cwd), GuardPath::new(TEMP)];
    let table: &[(&str, Option<RuleId>)] = &[
        ("cd ~/.claude-monitor && git commit -m x", None),
        ("cd $HOME/.claude-monitor && git push -u origin x", None),
        ("git -C ~/.claude-monitor commit -m x", None),
        ("cd /tmp/scratch && git init -q", None),
        (
            "cd ~/.claude && git pull --ff-only",
            Some(RuleId::WorkerGitOutside),
        ),
        ("cd && git pull", Some(RuleId::WorkerGitOutside)),
    ];
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command}"
        );
    }
    let writes: &[(&str, Option<RuleId>)] = &[
        ("~/.claude-monitor/SKILL.md", None),
        ("/tmp/todo.patch", None),
        ("~/.claude/AGENTS.md", Some(RuleId::WorkerEditOutside)),
    ];
    for (path, expected) in writes {
        let call = ToolCall::Write {
            tool: "Write",
            path,
        };
        assert_eq!(rule(&check_tool(&scope, &call)), *expected, "{path}");
    }
}

#[test]
fn user_only_matches_a_program_by_its_base_name() {
    let mut scope = worker("sand");
    scope.user_only = vec![
        "me-studio publish".to_owned(),
        "scripts/studio-publish.sh".to_owned(),
    ];
    let table: &[(&str, Option<RuleId>)] = &[
        (
            "/s/Code/me-studio/me-studio/target/release/me-studio.exe publish --project me-sim embed",
            Some(RuleId::UserOnly),
        ),
        (
            "'S:\\Code\\me-studio\\me-studio\\target\\release\\ME-STUDIO.EXE' publish x",
            Some(RuleId::UserOnly),
        ),
        ("me-studio publish plan", Some(RuleId::UserOnly)),
        (
            "bash S:/Code/me-studio/me-studio/scripts/studio-publish.sh me-sim upload",
            Some(RuleId::UserOnly),
        ),
        (
            "/s/Code/me-studio/me-studio/target/release/me-studio.exe analyze --json",
            None,
        ),
        ("my-me-studio publish", None),
        ("cat me-studio publish", None),
    ];
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command}"
        );
    }
}

#[test]
fn reading_a_script_is_not_running_it() {
    let table: &[(Role, &str, Option<RuleId>)] = &[
        (Role::Worker, "cat scripts/publish-now.sh", None),
        (Role::Worker, "wc -l scripts/publish-now.sh", None),
        (
            Role::Worker,
            "grep -n upload ./scripts/publish-now.sh",
            None,
        ),
        (
            Role::Worker,
            "sed -n 1,60p S:/Code/me-sim/me-sim/scripts/worktree.sh | grep new",
            None,
        ),
        (Role::Worker, "grep -n branch scripts/worktree.sh", None),
        (
            Role::Worker,
            "cat <<'EOF' > plan.md\ncargo build --release\nEOF",
            None,
        ),
        (Role::Worker, "cat scripts/publish-now.sh", None),
        (
            Role::Worker,
            "rtk grep -c publish scripts/publish-now.sh",
            None,
        ),
        (
            Role::Worker,
            "bash scripts/publish-now.sh --all",
            Some(RuleId::UserOnly),
        ),
    ];
    for (role, command, expected) in table {
        let scope = match role {
            Role::Worker => worker("sand"),
            Role::Console => console(),
            Role::Desk => desk(),
        };
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command}"
        );
    }
}

#[test]
fn write_table() {
    let table: &[(Role, &str, Option<RuleId>)] = &[
        (
            Role::Worker,
            "C:\\Users\\User\\AppData\\Local\\Temp\\claude\\pad\\a.txt",
            None,
        ),
        (Role::Worker, "S:/Code/me-sim/me-sim-sand/src/lib.rs", None),
        (Role::Worker, "src/lib.rs", None),
        (
            Role::Worker,
            "/s/Code/me-sim/me-sim-sand/../me-sim-sand/a.rs",
            None,
        ),
        (
            Role::Worker,
            "S:/Code/me-sim/me-sim/src/lib.rs",
            Some(RuleId::WorkerEditOutside),
        ),
        (
            Role::Worker,
            "../me-sim/src/lib.rs",
            Some(RuleId::WorkerEditOutside),
        ),
        (
            Role::Worker,
            "S:/Code/me-studio/me-studio/a.rs",
            Some(RuleId::WorkerReadOnly),
        ),
    ];
    for (role, path, expected) in table {
        let scope = match role {
            Role::Worker => worker("sand"),
            Role::Console => console(),
            Role::Desk => desk(),
        };
        let call = ToolCall::Write { tool: "Edit", path };
        assert_eq!(rule(&check_tool(&scope, &call)), *expected, "{role} {path}");
    }
}

#[test]
fn skills_and_agents() {
    let scope = worker("sand");
    let deny = |call: ToolCall<'_>| rule(&check_tool(&scope, &call));
    assert_eq!(
        deny(ToolCall::Skill { name: "ship" }),
        Some(RuleId::WorkerGlobalSkill),
        "ship"
    );
    assert_eq!(
        deny(ToolCall::Skill {
            name: "user:contribute"
        }),
        Some(RuleId::WorkerGlobalSkill),
        "qualified"
    );
    assert_eq!(
        deny(ToolCall::Skill {
            name: "video-analytics"
        }),
        None,
        "other skill"
    );
    let pr_project = Scope {
        own_delivery: false,
        ..worker("sand")
    };
    assert_eq!(
        rule(&check_tool(&pr_project, &ToolCall::Skill { name: "ship" })),
        None,
        "pr project"
    );
    let fable = ToolCall::Agent {
        tool: "Agent",
        model: Some("fable"),
        reason: false,
    };
    assert_eq!(deny(fable), Some(RuleId::WorkerFable), "fable");
    let allowed = Scope {
        fable_allowed: true,
        ..worker("sand")
    };
    assert_eq!(rule(&check_tool(&allowed, &fable)), None, "approved fable");
    let agent = |model: Option<&'static str>, reason: bool| ToolCall::Agent {
        tool: "Agent",
        model,
        reason,
    };
    assert_eq!(
        deny(agent(Some("opus"), false)),
        Some(RuleId::SubagentOpus),
        "opus"
    );
    assert_eq!(
        deny(agent(Some("Opus"), false)),
        Some(RuleId::SubagentOpus),
        "opus case"
    );
    assert_eq!(
        deny(agent(Some("claude-opus-5-5"), false)),
        Some(RuleId::SubagentOpus),
        "full id"
    );
    assert_eq!(deny(agent(Some("opus"), true)), None, "opus with reason");
    assert_eq!(deny(agent(Some("sonnet"), false)), None, "sonnet");
    assert_eq!(deny(agent(None, false)), None, "no model");
    let reviewer = Scope {
        reviewer: true,
        ..worker("sand")
    };
    assert_eq!(
        rule(&check_tool(&reviewer, &agent(Some("opus"), false))),
        None,
        "review part"
    );
}

#[test]
fn unmanaged_sessions_are_always_allowed() {
    let scope = Scope::default();
    assert_eq!(
        check_tool(&scope, &bash("git push origin master")),
        Decision::Allow,
        "no role"
    );
}

#[test]
fn repos_from_urls() {
    let table = [
        ("git@github.com:Ivan091/me-sim.git", Some("Ivan091/me-sim")),
        (
            "ssh://git@github.com/Ivan091/me-sim",
            Some("Ivan091/me-sim"),
        ),
        (
            "https://github.com/Ivan091/me-sim.git",
            Some("Ivan091/me-sim"),
        ),
        ("origin", None),
        ("S:/Code/x", None),
    ];
    for (url, expected) in table {
        assert_eq!(repo_from_url(url).as_deref(), expected, "{url}");
    }
}

fn ask(options: &[&str], header: &str, facts: AskFacts) -> Option<RuleId> {
    let questions = [Question {
        header,
        options: options.to_vec(),
    }];
    rule(&check_ask(&questions, facts))
}

#[test]
fn ask_table() {
    let met = AskFacts {
        push: Precondition::Met,
        review_file: Precondition::Met,
    };
    let table: &[(&[&str], &str, AskFacts, Option<RuleId>)] = &[
        (&["Ship it (Recommended)", "Drop it"], "Ship", met, None),
        (&["Ship it"], "Ship", met, Some(RuleId::AskOptionCount)),
        (&["a", "b", "c", "d", "e"], "Ship", met, None),
        (
            &["Ship it (Recommended)", "Needs changes"],
            "Ship",
            met,
            Some(RuleId::AskChangesOption),
        ),
        (
            &["Ship it", "Other"],
            "Ship",
            met,
            Some(RuleId::AskChangesOption),
        ),
        (&["Drop it", "Ship it (Recommended)"], "Ship", met, None),
        (&["A (Recommended)", "B (Recommended)"], "Ship", met, None),
        (
            &["Ship it (Recommended)", "Drop it"],
            "Ship",
            AskFacts {
                push: Precondition::Missing,
                ..met
            },
            Some(RuleId::AskPush),
        ),
        (
            &["Good (Recommended)", "Drop it"],
            "Review",
            AskFacts {
                review_file: Precondition::Missing,
                ..met
            },
            Some(RuleId::AskReviewFile),
        ),
        (
            &["Good (Recommended)", "Drop it"],
            "Ship",
            AskFacts {
                review_file: Precondition::Missing,
                ..met
            },
            None,
        ),
        (&["A", "B"], "x", AskFacts::default(), None),
    ];
    for (options, header, facts, expected) in table {
        assert_eq!(
            ask(options, header, *facts),
            *expected,
            "{options:?} {header} {facts:?}"
        );
    }
}

fn stop(facts: StopFacts<'_>) -> Option<RuleId> {
    rule(&check_stop(&facts))
}

const fn worker_facts() -> StopFacts<'static> {
    StopFacts {
        role: Role::Worker,
        task: Some(TaskState::Working),
        blocked_in_row: 0,
        asked: false,
        ask_open: false,
        reported: false,
        reported_done: false,
        close_refusal: None,
        keep: false,
        review_part: false,
        cause: &StuckCause::NothingPending,
        live_part: false,
        merge: MergeMode::Auto,
        background_live: false,
        stalled_part: None,
        reviewer_busy: false,
        waiting_on: None,
        merged_pr: false,
        wait_running: false,
        new_comments: None,
        unanswered_comments: 0,
        last_message: Some("Done with step 3."),
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "one table of every stop case")]
fn stop_table() {
    let base = worker_facts();
    let table: &[(StopFacts<'_>, Option<RuleId>, &str)] = &[
        (
            base,
            Some(RuleId::StopUnfinished),
            "silent stop while working",
        ),
        (
            StopFacts {
                asked: true,
                last_message: Some("Answered; are we done?"),
                ..base
            },
            Some(RuleId::StopPlainQuestion),
            "a plain question after an ask in the same turn",
        ),
        (
            StopFacts {
                asked: true,
                ..base
            },
            Some(RuleId::StopUnfinished),
            "an ask of the turn that is no longer open does not excuse the stop",
        ),
        (
            StopFacts {
                ask_open: true,
                ..base
            },
            None,
            "an ask waits on the user now",
        ),
        (
            StopFacts {
                reported: true,
                reported_done: false,
                close_refusal: None,
                ..base
            },
            Some(RuleId::StopUnfinished),
            "a blocked report does not excuse the stop",
        ),
        (
            StopFacts {
                reported: true,
                reported_done: true,
                ..base
            },
            None,
            "reported done while working",
        ),
        (StopFacts { keep: true, ..base }, None, "a keep task"),
        (
            StopFacts {
                review_part: true,
                ..base
            },
            None,
            "a review part is held by review-unfinished",
        ),
        (
            StopFacts {
                task: Some(TaskState::InReview),
                ..base
            },
            Some(RuleId::StopUnfinished),
            "in review",
        ),
        (
            StopFacts {
                last_message: Some("Shall I merge it?"),
                ..base
            },
            Some(RuleId::StopPlainQuestion),
            "a plain question",
        ),
        (
            StopFacts {
                ask_open: true,
                last_message: Some("Shall I go on?"),
                ..base
            },
            Some(RuleId::StopPlainQuestion),
            "an open ask does not excuse a plain question",
        ),
        (
            StopFacts {
                role: Role::Worker,
                task: None,
                last_message: Some("Want me to spawn it?**"),
                ..base
            },
            Some(RuleId::StopPlainQuestion),
            "the orchestrator asks in text",
        ),
        (
            StopFacts {
                role: Role::Worker,
                task: None,
                ..base
            },
            None,
            "the orchestrator ends a turn",
        ),
        (
            StopFacts {
                blocked_in_row: MAX_BLOCKS,
                ..base
            },
            None,
            "the block limit lets it stop",
        ),
    ];
    for (facts, expected, what) in table {
        assert_eq!(stop(*facts), *expected, "{what}");
    }
}

#[test]
fn stop_while_waiting_on_background_work() {
    let waiting = StopFacts {
        background_live: true,
        cause: &StuckCause::BackgroundWait,
        last_message: Some("The build runs in the background."),
        ..worker_facts()
    };
    assert_eq!(stop(waiting), None, "waiting on background work");
    assert_eq!(
        stop(StopFacts {
            last_message: Some("Waiting for the build, ok?"),
            ..waiting
        }),
        Some(RuleId::StopPlainQuestion),
        "background work does not excuse a plain question"
    );
    assert_eq!(
        stop(StopFacts {
            background_live: false,
            cause: &StuckCause::NothingPending,
            ..waiting
        }),
        Some(RuleId::StopUnfinished),
        "without it the stop is unfinished"
    );
}

#[test]
fn stop_while_a_job_runs() {
    let waiting = StopFacts {
        cause: &StuckCause::OwnJob,
        last_message: Some("Training runs; I will look at the next checkpoint."),
        ..worker_facts()
    };
    assert_eq!(stop(waiting), None, "waiting on its own running job");
    assert_eq!(
        stop(StopFacts {
            last_message: Some("Training runs; check back later?"),
            ..waiting
        }),
        Some(RuleId::StopPlainQuestion),
        "a running job does not excuse a plain question"
    );
}

const PR_157: WaitTarget<'static> = WaitTarget::Pr {
    number: 157,
    url: "https://github.com/o/r/pull/157",
    merges: Some(true),
};

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of every stop after a merge"
)]
fn stop_after_the_pull_request_merged() {
    let merged = StopFacts {
        task: Some(TaskState::Merged),
        merged_pr: true,
        last_message: Some("Merged."),
        ..worker_facts()
    };
    let table: &[(StopFacts<'_>, Option<RuleId>, &str)] = &[
        (
            merged,
            Some(RuleId::StopMergedNotDone),
            "a merged task whose worker stops without done",
        ),
        (
            StopFacts {
                task: Some(TaskState::InReview),
                ..merged
            },
            Some(RuleId::StopMergedNotDone),
            "the store still says in review though the host says merged",
        ),
        (
            StopFacts {
                reported: true,
                reported_done: false,
                close_refusal: None,
                ..merged
            },
            Some(RuleId::StopMergedNotDone),
            "a blocked report does not excuse it",
        ),
        (
            StopFacts {
                reported: true,
                reported_done: true,
                ..merged
            },
            Some(RuleId::StopMergedNotDone),
            "the close of a done report runs only while working",
        ),
        (
            StopFacts {
                merged_pr: false,
                ..merged
            },
            Some(RuleId::StopMergedNotDone),
            "the merged state alone is enough",
        ),
        (
            StopFacts {
                task: Some(TaskState::InReview),
                merged_pr: false,
                ..merged
            },
            Some(RuleId::StopUnfinished),
            "in review with no pull request merged",
        ),
        (
            StopFacts {
                cause: &StuckCause::OwnJob,
                ..merged
            },
            None,
            "a job still runs",
        ),
        (
            StopFacts {
                cause: &StuckCause::LivePart,
                live_part: true,
                ..merged
            },
            None,
            "a part is still live",
        ),
        (
            StopFacts {
                ask_open: true,
                ..merged
            },
            None,
            "an ask waits on the user",
        ),
        (
            StopFacts {
                keep: true,
                ..merged
            },
            None,
            "a keep task",
        ),
        (
            StopFacts {
                waiting_on: Some(PR_157),
                ..merged
            },
            Some(RuleId::StopUnfinished),
            "another pull request still waits unwatched",
        ),
    ];
    for (facts, expected, why) in table {
        assert_eq!(stop(*facts), *expected, "{why}");
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of every unwatched stop case"
)]
fn stop_while_waiting_unwatched() {
    let unwatched = StopFacts {
        task: Some(TaskState::InReview),
        waiting_on: Some(PR_157),
        last_message: Some("The pull request waits for its checks."),
        ..worker_facts()
    };
    let table: &[(StopFacts<'_>, Option<RuleId>, &str)] = &[
        (
            unwatched,
            Some(RuleId::StopUnfinished),
            "in review with an open pull request",
        ),
        (
            StopFacts {
                task: Some(TaskState::Working),
                ..unwatched
            },
            Some(RuleId::StopUnfinished),
            "working with an open pull request",
        ),
        (
            StopFacts {
                task: Some(TaskState::Merged),
                ..unwatched
            },
            Some(RuleId::StopUnfinished),
            "merged state with another pull request waiting",
        ),
        (
            StopFacts {
                task: Some(TaskState::Working),
                cause: &StuckCause::OwnJob,
                waiting_on: Some(WaitTarget::Job(4)),
                ..unwatched
            },
            None,
            "a running job is something running",
        ),
        (
            StopFacts {
                waiting_on: Some(WaitTarget::Review(12)),
                ..unwatched
            },
            Some(RuleId::StopUnfinished),
            "a running review",
        ),
        (
            StopFacts {
                wait_running: true,
                ..unwatched
            },
            None,
            "any live wait is something running, even one on another target",
        ),
        (
            StopFacts {
                wait_running: true,
                waiting_on: None,
                ..unwatched
            },
            None,
            "every target has a live wait",
        ),
        (
            StopFacts {
                task: Some(TaskState::Working),
                wait_running: true,
                waiting_on: None,
                ..unwatched
            },
            None,
            "any live wait excuses an unfinished working task",
        ),
        (
            StopFacts {
                asked: true,
                ..unwatched
            },
            Some(RuleId::StopUnfinished),
            "an ask of the turn that is not open does not excuse it",
        ),
        (
            StopFacts {
                ask_open: true,
                ..unwatched
            },
            None,
            "an ask waits on the user",
        ),
        (
            StopFacts {
                keep: true,
                ..unwatched
            },
            None,
            "a keep task",
        ),
        (
            StopFacts {
                role: Role::Worker,
                task: None,
                ..unwatched
            },
            None,
            "the orchestrator",
        ),
        (
            StopFacts {
                task: Some(TaskState::NeedsUser),
                ..unwatched
            },
            None,
            "needs the user",
        ),
        (
            StopFacts {
                task: Some(TaskState::Parking),
                ..unwatched
            },
            None,
            "parking",
        ),
        (
            StopFacts {
                waiting_on: None,
                ..unwatched
            },
            Some(RuleId::StopUnfinished),
            "nothing to wait on, nothing running",
        ),
        (
            StopFacts {
                blocked_in_row: MAX_BLOCKS,
                ..unwatched
            },
            None,
            "the block limit lets it stop",
        ),
        (
            StopFacts {
                last_message: Some("Shall I wait?"),
                ..unwatched
            },
            Some(RuleId::StopPlainQuestion),
            "a plain question comes first",
        ),
        (
            StopFacts {
                reported: true,
                ..unwatched
            },
            Some(RuleId::StopUnfinished),
            "a blocked report does not excuse it",
        ),
        (
            StopFacts {
                background_live: true,
                cause: &StuckCause::BackgroundWait,
                ..unwatched
            },
            None,
            "background work wakes the session",
        ),
        (
            StopFacts {
                cause: &StuckCause::LivePart,
                live_part: true,
                ..unwatched
            },
            None,
            "a lead waits on a part or its review part",
        ),
        (
            StopFacts {
                role: Role::Desk,
                last_message: Some("Which one?"),
                task: None,
                waiting_on: None,
                ..unwatched
            },
            Some(RuleId::StopPlainQuestion),
            "the desk may not end a turn with a plain question",
        ),
        (
            StopFacts {
                role: Role::Console,
                last_message: Some("Which one?"),
                task: None,
                waiting_on: None,
                ..unwatched
            },
            None,
            "the console may end a turn with a plain question",
        ),
    ];
    for (facts, expected, what) in table {
        assert_eq!(stop(*facts), *expected, "{what}");
    }
}

#[test]
fn the_unwatched_stop_names_the_exact_command() {
    let facts = StopFacts {
        task: Some(TaskState::InReview),
        waiting_on: Some(PR_157),
        last_message: None,
        ..worker_facts()
    };
    let (rule_id, reason) = match check_stop(&facts) {
        Decision::Deny(verdict) => (Some(verdict.rule), verdict.reason),
        Decision::Allow | Decision::Rewrite(_) => (None, String::new()),
    };
    assert_eq!(rule_id, Some(RuleId::StopUnfinished), "the rule");
    assert!(
        reason.contains("`headwork wait --checks https://github.com/o/r/pull/157 --merge` (checks, then the merge)")
            && reason.contains("`headwork wait --pr https://github.com/o/r/pull/157 --merged` (a merge by someone else)")
            && reason.contains("pull request 157")
            && reason.contains("run_in_background"),
        "{reason}"
    );
}

#[test]
fn a_live_part_alone_keeps_a_reported_done_stop_from_closing() {
    let done = StopFacts {
        reported: true,
        reported_done: true,
        cause: &StuckCause::ReviewNeverStarted(4),
        ..worker_facts()
    };
    assert!(closes_on_stop(&done), "nothing holds the close back");
    let beside_a_part = StopFacts {
        live_part: true,
        ..done
    };
    assert_eq!(stop(beside_a_part), None, "the stop itself is allowed");
    assert!(!closes_on_stop(&beside_a_part), "the part still works");
}

fn refusal(facts: StopFacts<'_>) -> String {
    match check_stop(&facts) {
        Decision::Deny(verdict) => verdict.reason,
        Decision::Allow | Decision::Rewrite(_) => String::new(),
    }
}

fn cause_line(cause: &StuckCause, merge: MergeMode) -> String {
    let line = cause.line(false, merge).unwrap_or_default();
    assert!(line.starts_with("headwork: "), "{cause:?} has a line");
    line.replacen("headwork: ", "", 1)
}

#[test]
fn the_refusal_leaves_out_the_line_the_pull_request_hint_already_says() {
    for (cause, said_by_the_hint) in [
        (StuckCause::PrOpen(157), true),
        (StuckCause::PrMerged(157), true),
        (StuckCause::ReviewFinished(4), true),
        (StuckCause::PrChecksFailing(157), false),
    ] {
        let reason = refusal(StopFacts {
            cause: &cause,
            waiting_on: Some(PR_157),
            ..worker_facts()
        });
        let line = cause_line(&cause, MergeMode::Auto);
        assert_eq!(
            reason.contains(&line),
            !said_by_the_hint,
            "{cause:?}: {reason}"
        );
        assert!(!reason.starts_with("headwork: "), "{cause:?}: {reason}");
        assert!(reason.contains("pull request 157"), "{cause:?}: {reason}");
    }
}

#[test]
fn the_refusal_without_a_target_says_the_line_of_the_tasks_merge_mode() {
    let cause = StuckCause::PrOpen(157);
    for merge in [MergeMode::Auto, MergeMode::Ask] {
        let reason = refusal(StopFacts {
            cause: &cause,
            merge,
            ..worker_facts()
        });
        assert!(
            reason.starts_with(&cause_line(&cause, merge)),
            "{merge:?}: {reason}"
        );
    }
}

#[test]
fn a_quiet_part_is_named_once_in_the_refusal() {
    let part = headwork_core::wake::StalledPart {
        name: "demo-sand-fix".to_owned(),
        why: headwork_core::wake::NoWake::Quiet,
    };
    let cause = StuckCause::PartQuiet(part.clone());
    let reason = refusal(StopFacts {
        cause: &cause,
        stalled_part: Some(&part),
        ..worker_facts()
    });
    assert_eq!(reason.matches(&part.to_string()).count(), 1, "{reason}");
}

const COVERED_STATES: [TaskState; 3] = [TaskState::Working, TaskState::InReview, TaskState::Merged];

fn unfinished_rule(state: TaskState) -> RuleId {
    if state == TaskState::Merged {
        RuleId::StopMergedNotDone
    } else {
        RuleId::StopUnfinished
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of every way out and exemption"
)]
fn stop_unfinished_three_ways_out() {
    let base = worker_facts();
    let mut rows: Vec<(StopFacts<'_>, Option<RuleId>, String)> = Vec::new();
    for state in COVERED_STATES {
        let at = StopFacts {
            task: Some(state),
            ..base
        };
        rows.push((
            at,
            Some(unfinished_rule(state)),
            format!("{state}: no way out"),
        ));
        let ways: [(&str, StopFacts<'_>, bool); 6] = [
            (
                "reported done",
                StopFacts {
                    reported: true,
                    reported_done: true,
                    ..at
                },
                state == TaskState::Working,
            ),
            (
                "an open ask",
                StopFacts {
                    ask_open: true,
                    ..at
                },
                true,
            ),
            (
                "a live wait",
                StopFacts {
                    wait_running: true,
                    ..at
                },
                true,
            ),
            (
                "a running job",
                StopFacts {
                    cause: &StuckCause::OwnJob,
                    ..at
                },
                true,
            ),
            (
                "a live part",
                StopFacts {
                    cause: &StuckCause::LivePart,
                    live_part: true,
                    ..at
                },
                true,
            ),
            (
                "background work",
                StopFacts {
                    background_live: true,
                    cause: &StuckCause::BackgroundWait,
                    ..at
                },
                true,
            ),
        ];
        for (way, facts, excuses) in ways {
            let expected = if excuses {
                None
            } else {
                Some(unfinished_rule(state))
            };
            rows.push((facts, expected, format!("{state}: {way}")));
        }
        rows.push((
            StopFacts { asked: true, ..at },
            Some(unfinished_rule(state)),
            format!("{state}: an ask of the turn alone"),
        ));
        rows.push((
            StopFacts {
                reported: true,
                ..at
            },
            Some(unfinished_rule(state)),
            format!("{state}: a blocked report alone"),
        ));
        rows.push((
            StopFacts {
                blocked_in_row: MAX_BLOCKS,
                ..at
            },
            None,
            format!("{state}: the cap"),
        ));
        rows.push((
            StopFacts {
                blocked_in_row: MAX_BLOCKS - 1,
                ..at
            },
            Some(unfinished_rule(state)),
            format!("{state}: one block under the cap"),
        ));
        rows.push((
            StopFacts { keep: true, ..at },
            None,
            format!("{state}: a keep task"),
        ));
        rows.push((
            StopFacts {
                review_part: true,
                ..at
            },
            None,
            format!("{state}: a review part"),
        ));
        for role in [Role::Console, Role::Desk] {
            rows.push((
                StopFacts { role, ..at },
                None,
                format!("{state}: role {role:?}"),
            ));
        }
    }
    rows.push((StopFacts { task: None, ..base }, None, "no task".to_owned()));
    for state in TaskState::ALL {
        if !COVERED_STATES.contains(state) {
            rows.push((
                StopFacts {
                    task: Some(*state),
                    ..base
                },
                None,
                format!("{state}: not a covered state"),
            ));
        }
    }
    for (facts, expected, what) in &rows {
        assert_eq!(stop(*facts), *expected, "{what}");
    }
}

fn covered_state() -> impl Strategy<Value = TaskState> {
    proptest::sample::select(COVERED_STATES.to_vec())
}

proptest! {
    #[test]
    fn a_worker_without_a_way_out_is_denied_until_the_cap(
        state in covered_state(),
        blocked_in_row in 0..(MAX_BLOCKS + 6),
        asked: bool,
        reported: bool,
        merged_pr: bool,
        waiting_on in proptest::option::of(Just(PR_157)),
    ) {
        let facts = StopFacts {
            task: Some(state),
            blocked_in_row,
            asked,
            reported,
            merged_pr,
            waiting_on,
            ..worker_facts()
        };
        let decision = check_stop(&facts);
        prop_assert_eq!(
            matches!(decision, Decision::Deny(_)),
            blocked_in_row < MAX_BLOCKS,
            "{:?}",
            decision
        );
    }

    #[test]
    fn at_the_cap_every_stop_is_allowed(
        state in proptest::sample::select(TaskState::ALL.to_vec()),
        blocked_in_row in MAX_BLOCKS..(MAX_BLOCKS + 50),
        asked: bool,
        ask_open: bool,
        reported: bool,
        reported_done: bool,
        keep: bool,
        review_part: bool,
        cause in proptest::sample::select(StuckCause::rows().to_vec()),
        background_live: bool,
        live_part: bool,
        wait_running: bool,
        merged_pr: bool,
        reviewer_busy: bool,
        question: bool,
    ) {
        let facts = StopFacts {
            task: Some(state),
            blocked_in_row,
            asked,
            ask_open,
            reported,
            reported_done,
            keep,
            review_part,
            cause: &cause,
            background_live,
            live_part,
            stalled_part: None,
            wait_running,
            merged_pr,
            reviewer_busy,
            last_message: Some(if question { "Shall I go on?" } else { "Done." }),
            ..worker_facts()
        };
        prop_assert_eq!(check_stop(&facts), Decision::Allow, "{:?}", facts);
    }
}

fn car_training() -> Scope {
    Scope {
        cwd: MAIN.to_owned(),
        writable: vec![GuardPath::new(MAIN), GuardPath::new(TEMP)],
        branch: Some("master".to_owned()),
        extra_writable: vec![
            GuardPath::new("S:/Code/notes/handoff-car-training.md"),
            GuardPath::new("S:/Code/notes/night-results"),
        ],
        ..worker("master")
    }
}

#[test]
fn a_worker_writes_its_extra_paths_and_nothing_beside_them() {
    let scope = car_training();
    let table: &[(&str, Option<RuleId>)] = &[
        (r"S:\Code\notes\handoff-car-training.md", None),
        ("/s/Code/notes/night-results/2026-11-02.md", None),
        ("S:/Code/notes/night-results/sub/x.md", None),
        (
            "S:/Code/notes/approval-friction-plan.md",
            Some(RuleId::WorkerEditOutside),
        ),
        (
            "S:/Code/notes/handoff-car-training.md.bak",
            Some(RuleId::WorkerEditOutside),
        ),
        ("S:/Code/todo.md", Some(RuleId::WorkerEditOutside)),
        ("S:/Code/briefs/x.md", Some(RuleId::WorkerEditOutside)),
        ("S:/Code/CLAUDE.md", Some(RuleId::WorkerEditOutside)),
    ];
    for (path, want) in table {
        let call = ToolCall::Write { tool: "Edit", path };
        assert_eq!(rule(&check_tool(&scope, &call)), *want, "{path}");
    }
    let without = worker("master");
    let call = ToolCall::Write {
        tool: "Write",
        path: "S:/Code/notes/handoff-car-training.md",
    };
    assert_eq!(
        rule(&check_tool(&without, &call)),
        Some(RuleId::WorkerEditOutside),
        "no grant, no write"
    );
}

#[test]
fn a_worker_commits_its_extra_paths_in_their_notes_repository() {
    let scope = car_training();
    let allowed = [
        "cd S:/Code/notes && git add handoff-car-training.md night-results/2026-11-02.md && git commit -q -m \"docs: v5n\" && git push -q",
        "cd /s/Code && git add notes/handoff-car-training.md notes/night-results/2026-11-02.md && git commit -q -m x && git push -q",
        "cd /s/Code && git add notes/night-results && git commit -qm \"docs: x\" && git push -q origin master",
        "git -C S:/Code add -- notes/night-results/a.md",
        "git -C S:/Code commit -m x -- notes/handoff-car-training.md",
        "git -C S:/Code/notes pull --rebase -q",
        "cd S:/Code/notes/night-results && git add . && git commit -m x",
        "git -C S:/Code rm notes/night-results/old.md",
    ];
    for command in allowed {
        assert_eq!(rule(&check_tool(&scope, &bash(command))), None, "{command}");
    }
    let refused = [
        "cd /s/Code && git add notes",
        "cd /s/Code && git add -A",
        "cd /s/Code && git add .",
        "cd /s/Code && git add todo.md",
        "cd S:/Code/notes && git add -u",
        "git -C S:/Code add :/",
        "git -C S:/Code add --pathspec-from-file=list.txt",
        "git -C S:/Code commit -am x",
        "git -C S:/Code commit -a -m x",
        "git -C S:/Code commit --all -m x",
        "git -C S:/Code commit --amend --no-edit",
        "git -C S:/Code commit -m x todo.md",
        "git -C S:/Code commit -m x -- briefs/a.md",
        "git -C S:/Code push --force",
        "git -C S:/Code push -f origin master",
        "git -C S:/Code push origin +master",
        "git -C S:/Code push origin :old",
        "git -C S:/Code push --delete origin old",
        "git -C S:/Code reset --hard",
        "git -C S:/Code checkout -- todo.md",
        "git -C S:/Code merge origin/master",
        "git -C S:/Code stash",
        "git -C S:/Code/me-studio/me-studio commit -m x",
    ];
    for command in refused {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            Some(RuleId::WorkerGitOutside),
            "{command}"
        );
    }
}

#[test]
fn granted_notes_git_skips_the_default_branch_and_push_repository_rules() {
    let scope = car_training();
    assert_eq!(
        rule(&check_tool(
            &scope,
            &bash("cd S:/Code/notes && git commit -m x && git push")
        )),
        None,
        "code-home is committed on master by design"
    );
    assert_eq!(
        rule(&check_tool(&scope, &bash("git commit -m x"))),
        Some(RuleId::WorkerDefaultBranch),
        "its own checkout on master stays refused"
    );
    assert_eq!(
        rule(&check_tool(&scope, &bash("git push fork x"))),
        Some(RuleId::WorkerPushRepo),
        "its own checkout keeps the repository rule"
    );
}

#[test]
fn a_refusal_in_a_granted_repository_says_why() {
    let scope = car_training();
    let decision = check_tool(&scope, &bash("cd S:/Code && git add todo.md"));
    let reason = decision
        .verdict()
        .map(|verdict| verdict.reason.clone())
        .unwrap_or_default();
    assert!(
        reason.contains("s:/code/todo.md is not one of the paths"),
        "{reason}"
    );
}

#[test]
fn a_branch_deleted_from_the_main_checkout_is_sent_to_the_own_worktree() {
    let decision = check_tool(
        &worker("sand"),
        &bash("git -C S:/Code/me-sim/me-sim branch -D backup"),
    );
    let reason = decision
        .verdict()
        .map(|verdict| verdict.reason.clone())
        .unwrap_or_default();
    assert!(
        reason.contains("your worktree shares the branches"),
        "{reason}"
    );
}

#[test]
fn a_repository_in_the_scratchpad_is_a_temp_repository() {
    let pad = "C:/Users/User/AppData/Local/Temp/claude/x/scratchpad";
    for (reviewer, explorer) in [(true, false), (false, true)] {
        let mut scope = Scope {
            reviewer,
            explorer,
            ..worker("sand")
        };
        scope.writable.push(GuardPath::new(pad));
        let command = format!("cd {pad}/repo && git init && git add -A && git commit -m x");
        assert_eq!(
            rule(&check_tool(&scope, &bash(&command))),
            None,
            "{command}"
        );
    }
}

#[test]
fn a_reviewer_lead_commits_in_no_granted_repository() {
    let scope = Scope {
        reviewer: true,
        extra_writable: vec![GuardPath::new("S:/Code/notes/report.md")],
        ..worker("sand")
    };
    assert_eq!(
        rule(&check_tool(
            &scope,
            &bash("git -C S:/Code/notes commit -m x report.md")
        )),
        Some(RuleId::ReviewerWrite)
    );
}

const SCRATCH_REPO: &str = "C:/Users/User/AppData/Local/Temp/claude/x/repo";

#[test]
fn explore_write_table() {
    let mut scope = Scope {
        explorer: true,
        own_delivery: false,
        extra_writable: vec![GuardPath::new("S:/Code/notes/report.md")],
        ..worker("sand")
    };
    scope
        .writable
        .push(GuardPath::new("C:/Users/User/.claude/projects"));
    let refused = [
        "git commit -m x",
        "git push origin sand",
        "cd src && git commit -am x",
        "gh pr create --title x",
        "gh pr merge 3",
        "gh pr edit 3 --title x",
        "gh pr close 3",
        "gh pr comment 3 --body x",
        "gh pr review 3 --approve",
        "headwork wait --checks https://github.com/a/b/pull/1 --merge",
        "git --git-dir=.git commit -am x",
        "git --git-dir=.git push origin sand",
        "git --work-tree=. commit -m x",
        "git --work-tree=/tmp/x commit -m x",
        "(cd -); git commit -m x",
        "(cd /tmp/r && git init); git commit -am x",
    ];
    for command in refused {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            Some(RuleId::ExploreWrite),
            "{command}"
        );
    }
    let allowed = [
        "gh pr view 3",
        "git merge --ff-only origin/master",
        "git checkout --detach origin/master",
        "git checkout -b x",
        "git switch -c y",
        "git restore src/lib.rs",
        "git reset --hard",
        "git apply x.patch",
        "git add -A",
        "git stash",
        "git worktree add ../x",
        "git init /tmp/r",
        "cd /tmp/r && git init && git add -A && git commit -qm x",
        "cd \"$d\" && git init -q && git commit -qm x",
        "cd - && git commit -m x",
        "git -C S:/Code/notes commit -m x report.md",
    ];
    for command in allowed {
        assert_eq!(rule(&check_tool(&scope, &bash(command))), None, "{command}");
    }
    let scratch = format!("git -C {SCRATCH_REPO} commit -m x && git -C {SCRATCH_REPO} push");
    assert_eq!(
        rule(&check_tool(&scope, &bash(&scratch))),
        None,
        "{scratch}"
    );
    assert_eq!(
        rule(&check_tool(&scope, &bash("git -C /elsewhere commit -m x"))),
        Some(RuleId::WorkerGitOutside),
        "another folder is judged as a worker's"
    );
    let edits = [
        ("S:/Code/me-sim/me-sim-sand/src/lib.rs", None),
        ("C:/Users/User/AppData/Local/Temp/claude/x/notes.md", None),
        ("C:/Users/User/.claude/projects/p/memory/a.md", None),
        ("S:/Code/notes/report.md", None),
        ("S:/Code/notes/other.md", Some(RuleId::ExploreWrite)),
        (
            "S:/Code/me-sim/me-sim/src/lib.rs",
            Some(RuleId::ExploreWrite),
        ),
    ];
    for (path, want) in edits {
        let call = ToolCall::Write { tool: "Edit", path };
        assert_eq!(rule(&check_tool(&scope, &call)), want, "{path}");
    }
}

const REVIEWER_REFUSED: &[&str] = &[
    "git commit -m x",
    "git push origin x",
    "git tag v1",
    "git tag -d v1",
    "git branch x",
    "git branch -D x",
    "git checkout -b x",
    "git switch -c x",
    "git switch master",
    "git fetch origin master:master",
    "git merge origin/master",
    "git rebase origin/master",
    "git cherry-pick abc",
    "git pull",
    "git stash",
    "git checkout topic",
    "git checkout -",
    "git checkout release/1.2",
    "git checkout topic --",
    "git checkout --conflict merge topic",
    "git --work-tree=/tmp/x commit --allow-empty -m x",
    "git --work-tree=/tmp/x push origin HEAD:topic",
    "git checkout -B master HEAD",
    "git checkout --orphan x",
    "git checkout -t origin/x",
    "git checkout --track origin/x",
    "git switch -d -c x",
    "git switch --detach -C x",
    "git switch --detach --create x",
    "git switch --detach --force-create x",
    "git switch --detach --orphan x",
    "git update-ref refs/heads/x HEAD",
    "git symbolic-ref HEAD refs/heads/x",
    "git apply x.patch",
    "git --git-dir=.git commit -m x",
    "git --work-tree=. commit -am x",
    "git --git-dir .git branch -D y",
    "(cd /tmp/r && git init); git commit -m x",
    "cd /tmp/r | cat; git commit -m x",
    "gh pr create --title x",
    "gh pr merge 3",
    "gh pr edit 3 --title x",
    "gh pr close 3",
    "gh pr comment 3 --body x",
    "gh pr review 3 --approve",
    "headwork wait --checks https://github.com/a/b/pull/1 --merge",
];

#[test]
fn reviewer_write_table() {
    let scope = Scope {
        reviewer: true,
        own_delivery: false,
        ..worker("HEAD")
    };
    for command in REVIEWER_REFUSED {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            Some(RuleId::ReviewerWrite),
            "{command}"
        );
    }
    let allowed = [
        "git fetch",
        "git fetch origin pull/3/head",
        "git checkout --detach FETCH_HEAD",
        "git checkout abc123",
        "git checkout origin/master",
        "git checkout HEAD~2",
        "git checkout -- src/lib.rs",
        "git checkout .",
        "git checkout origin/master src/lib.rs",
        "(cd -); git checkout .",
        "git switch -d origin/master",
        "git apply --check x.patch",
        "git symbolic-ref HEAD",
        "git fetch --depth 1 origin",
        "cd - && git commit -m x",
        "git --git-dir=/tmp/r/.git commit -m x",
        "(cd /tmp/r && git init && git commit -qm x)",
        "git switch --detach origin/master",
        "git restore .",
        "git reset --hard",
        "git diff abc def",
        "git init /tmp/r",
        "cd /tmp/r && git init && git commit -qm x && git branch b && git tag t",
        "cargo --version",
        "cargo fmt --all --check",
        "cargo nextest --version",
        "gh pr view 3",
    ];
    for command in allowed {
        assert_eq!(rule(&check_tool(&scope, &bash(command))), None, "{command}");
    }
    let scratch = format!("git -C {SCRATCH_REPO} commit -m x");
    assert_eq!(
        rule(&check_tool(&scope, &bash(&scratch))),
        None,
        "{scratch}"
    );
    assert_eq!(
        rule(&check_tool(&scope, &bash("cargo test"))),
        Some(RuleId::HeavyUngated),
        "a build is the gate rule's alone"
    );
    let edits = [
        ("C:/Users/User/AppData/Local/Temp/claude/x/notes.md", None),
        (
            "S:/Code/me-sim/me-sim-sand/src/lib.rs",
            Some(RuleId::ReviewerWrite),
        ),
    ];
    for (path, want) in edits {
        let call = ToolCall::Write { tool: "Edit", path };
        assert_eq!(rule(&check_tool(&scope, &call)), want, "{path}");
    }
}
#[test]
fn explore_write_does_not_see_shell_writes_inside_the_folder() {
    let scope = Scope {
        explorer: true,
        own_delivery: false,
        ..worker("HEAD")
    };
    for command in [
        "echo x > src/lib.rs",
        "sed -i s/a/b/ src/lib.rs",
        "tee src/lib.rs",
        "cp a.rs src/lib.rs",
        "mv a.rs src/lib.rs",
    ] {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            None,
            "a known limit, left to the explorer rules: {command}"
        );
    }
}

#[test]
fn a_lead_waiting_on_a_live_part_may_stop() {
    let waiting = StopFacts {
        role: Role::Worker,
        task: Some(TaskState::Working),
        blocked_in_row: 0,
        asked: false,
        reported: false,
        reported_done: false,
        close_refusal: None,
        keep: false,
        cause: &StuckCause::LivePart,
        live_part: true,
        merge: MergeMode::Auto,
        background_live: false,
        ask_open: false,
        review_part: false,
        stalled_part: None,
        merged_pr: false,
        reviewer_busy: false,
        waiting_on: None,
        wait_running: false,
        new_comments: None,
        unanswered_comments: 0,
        last_message: Some("The review part runs; I wait for its report."),
    };
    assert_eq!(stop(waiting), None, "a lead waits for its part");
    assert_eq!(
        stop(StopFacts {
            last_message: Some("Shall I wait for the part?"),
            ..waiting
        }),
        Some(RuleId::StopPlainQuestion),
        "a live part does not excuse a plain question"
    );
    assert_eq!(
        stop(StopFacts {
            cause: &StuckCause::NothingPending,
            live_part: false,
            ..waiting
        }),
        Some(RuleId::StopUnfinished),
        "without a live part the stop is unfinished"
    );
}

#[test]
fn a_stop_with_a_requested_review_nobody_started_is_refused_as_unfinished() {
    let facts = StopFacts {
        cause: &StuckCause::ReviewNeverStarted(4),
        ..worker_facts()
    };
    assert_eq!(
        stop(facts),
        Some(RuleId::StopUnfinished),
        "the enforced rule"
    );
    assert!(
        check_stop(&facts)
            .verdict()
            .is_some_and(|verdict| verdict.reason.contains("start it with review_start")),
        "the refusal names the way out"
    );
}

#[test]
fn a_reviewer_lead_with_work_left_may_not_stop_unless_it_asks() {
    let facts = StopFacts {
        role: Role::Worker,
        task: Some(TaskState::Working),
        blocked_in_row: 0,
        asked: false,
        reported: true,
        reported_done: false,
        close_refusal: None,
        keep: false,
        cause: &StuckCause::NothingPending,
        live_part: false,
        merge: MergeMode::Auto,
        merged_pr: false,
        background_live: false,
        ask_open: false,
        review_part: false,
        stalled_part: None,
        reviewer_busy: true,
        waiting_on: None,
        wait_running: false,
        new_comments: None,
        unanswered_comments: 0,
        last_message: Some("Nodes are running."),
    };
    assert_eq!(
        stop(facts),
        Some(RuleId::ReviewUnfinished),
        "ready nodes or verdicts hold it"
    );
    assert_eq!(
        stop(StopFacts {
            asked: true,
            ask_open: true,
            ..facts
        }),
        None,
        "a dispute ask that waits on the user lets it wait"
    );
    assert_eq!(
        stop(StopFacts {
            reviewer_busy: false,
            ..facts
        }),
        Some(RuleId::StopUnfinished),
        "no node left, but a blocked report is no way out of stop-unfinished"
    );
    assert_eq!(
        stop(StopFacts {
            background_live: true,
            cause: &StuckCause::BackgroundWait,
            ..facts
        }),
        None,
        "a lead waiting on its background node or re-check subagents may stop"
    );
}

type Row<'a> = (Option<&'a str>, &'a [&'a str], &'a str, Option<RuleId>);

fn lease_scope(branch: Option<&str>, allowed_repos: &[&str]) -> Scope {
    Scope {
        branch: branch.map(str::to_owned),
        allowed_repos: allowed_repos
            .iter()
            .map(|repo| (*repo).to_owned())
            .collect(),
        ..worker("sand")
    }
}

#[test]
fn a_lease_push_needs_a_known_branch_only_to_name_its_target() {
    let call = |command| ToolCall::Bash { command };
    let table: &[Row<'_>] = &[
        (None, &[], "git push --force-with-lease origin sand", None),
        (
            None,
            &[],
            "git push --force-with-lease",
            Some(RuleId::WorkerForcePush),
        ),
        (
            Some("HEAD"),
            &[],
            "git push --force-with-lease origin HEAD",
            Some(RuleId::WorkerForcePush),
        ),
        (
            Some("HEAD"),
            &[],
            "git push --force-with-lease origin HEAD:sand",
            None,
        ),
        (
            Some("master"),
            &[],
            "git push --force-with-lease origin HEAD",
            Some(RuleId::WorkerDefaultBranch),
        ),
        (
            Some("sand"),
            &["Ivan091/me-sim"],
            "git push --force-with-lease origin sand",
            None,
        ),
        (
            Some("sand"),
            &["Ivan091/me-sim"],
            "git push --force-with-lease fork sand",
            Some(RuleId::WorkerPushRepo),
        ),
    ];
    for (branch, repos, command, expected) in table {
        let scope = lease_scope(*branch, repos);
        assert_eq!(
            rule(&check_tool(&scope, &call(command))),
            *expected,
            "{command} on {branch:?}"
        );
    }
}

#[test]
fn a_worker_runs_heavy_commands_only_inside_a_gate() {
    let heavy = Some(RuleId::HeavyUngated);
    let table: &[(&str, Option<RuleId>)] = &[
        ("cargo build", heavy),
        ("cargo build --release -p render", heavy),
        ("cargo test --workspace", heavy),
        ("cargo clippy --all-targets -- -D warnings", heavy),
        ("cargo bench", heavy),
        ("cargo +nightly test", heavy),
        ("cargo --locked build", heavy),
        ("cargo --manifest-path crates/core/Cargo.toml test", heavy),
        ("cargo --manifest-path=crates/core/Cargo.toml test", heavy),
        ("cargo -C crates/core build", heavy),
        ("cargo --config net.offline=true test", heavy),
        ("cargo -Z unstable-options clippy", heavy),
        ("cargo --color always bench", heavy),
        ("cargo +nightly --color never -C x test", heavy),
        ("cargo -C build check", None),
        ("cargo --config build fmt", None),
        ("cargo --explain test", None),
        ("RUSTFLAGS=-Dwarnings cargo test", heavy),
        ("cd crates/core && cargo test", heavy),
        ("cargo fmt && cargo test", heavy),
        ("git status; cargo build", heavy),
        ("cat log | cargo test", heavy),
        ("time cargo test", heavy),
        ("env FOO=1 cargo build", heavy),
        ("bash -c \"cargo test\"", heavy),
        ("C:/Users/User/.cargo/bin/cargo.exe test", heavy),
        ("bash scripts/check.sh", heavy),
        ("bash scripts/check.sh --quick", heavy),
        ("./scripts/check.sh", heavy),
        ("scripts/check.sh --quick", heavy),
        ("sh -x S:/Code/headwork/scripts/check.sh", heavy),
        ("bash tools/check.sh", heavy),
        ("headwork gate run cpu -- cargo test", None),
        (
            "headwork gate run cpu -- bash scripts/check.sh --quick",
            None,
        ),
        ("headwork.exe gate run gpu -- cargo build", None),
        (
            "C:/Users/User/.local/bin/headwork.exe gate run cpu -- cargo test",
            None,
        ),
        ("~/.local/bin/headwork gate run cpu -- cargo clippy", None),
        (
            "cd crates/core && headwork gate run cpu -- cargo test",
            None,
        ),
        ("headwork gate run cpu -- cargo test && cargo build", heavy),
        ("cargo test && headwork gate run cpu -- cargo test", heavy),
        ("bash scripts/heavy.sh cargo test", None),
        ("scripts/heavy.sh cargo build --release", None),
        ("./scripts/heavy.sh bash scripts/check.sh", None),
        ("cargo run --release -p tool", None),
        ("cargo fmt", None),
        ("cargo fmt --check", None),
        ("cargo doc", None),
        ("cargo check", None),
        ("cargo --version", None),
        ("echo cargo test", None),
        ("echo \"cargo build\"", None),
        ("git commit -m \"cargo test\"", None),
        ("grep -n 'cargo build' README.md", None),
        ("cat scripts/check.sh", None),
        ("ls scripts/check.sh", None),
        ("bash scripts/other.sh", None),
        ("bash scripts/precheck.sh", None),
        ("bash scripts/my-check.sh --quick", None),
        ("bash scripts/nocheck.sh", None),
        ("bash scripts/notheavy.sh cargo build", None),
        ("bash scripts/check.sh.bak", None),
        ("bash S:/Code/headwork/scripts/Check.sh", heavy),
        ("headwork gate status", None),
        ("headwork board", None),
        ("rustc --version", None),
        ("cargo-test-helper run", None),
    ];
    let scope = worker("sand");
    for (command, expected) in table {
        let rule = match check_tool(&scope, &bash(command)) {
            Decision::Allow | Decision::Rewrite(_) => None,
            Decision::Deny(verdict) => Some(verdict.rule),
        };
        assert_eq!(rule, *expected, "{command}");
    }
}

#[test]
fn the_heavy_rule_names_the_gate_command_for_a_worker_and_a_reviewer_lead_alike() {
    let verdict = |scope: &Scope| match check_tool(scope, &bash("cargo test")) {
        Decision::Deny(verdict) => Some((verdict.rule, verdict.reason)),
        Decision::Allow | Decision::Rewrite(_) => None,
    };
    let (rule, reason) = verdict(&worker("sand")).unwrap_or((RuleId::UserOnly, String::new()));
    assert_eq!(rule, RuleId::HeavyUngated);
    assert!(
        reason.contains(
            "heavy work outside a gate: run it as `headwork gate run cpu -- <the command>`"
        ) && reason.contains("background"),
        "{reason}"
    );
    let reviewer = Scope {
        reviewer: true,
        ..worker("sand")
    };
    let rule_of = |scope: &Scope| verdict(scope).map(|(rule, _)| rule);
    assert_eq!(rule_of(&reviewer), Some(RuleId::HeavyUngated));
}

#[test]
fn a_worker_or_an_explorer_never_runs_a_hook_from_its_shell() {
    let denied = Some(RuleId::WorkerHookCli);
    let table: &[(&str, Option<RuleId>)] = &[
        ("headwork hook post-tool-use", denied),
        ("headwork hook PostToolUse < input.json", denied),
        ("echo '{}' | headwork hook pre-tool-use", denied),
        ("headwork.exe hook session-start", denied),
        ("~/.local/bin/headworkw.exe hook stop", denied),
        ("cargo run -p headwork -- hook post-tool-use", denied),
        ("\"$HEADWORK_EXE\" hook post-tool-use", denied),
        ("bash -c \"headwork hook post-tool-use\"", denied),
        ("headwork --json hook post-tool-use", denied),
        ("headwork hook --help", None),
        ("headwork board", None),
        ("headwork backlog list", None),
        ("echo headwork hook post-tool-use", None),
        ("grep hook docs/backlog.md", None),
    ];
    let explorer = Scope {
        explorer: true,
        ..worker("sand")
    };
    for scope in [worker("sand"), explorer] {
        for (command, expected) in table {
            let rule = match check_tool(&scope, &bash(command)) {
                Decision::Allow | Decision::Rewrite(_) => None,
                Decision::Deny(verdict) => Some(verdict.rule),
            };
            assert_eq!(rule, *expected, "{command}");
        }
    }
    assert_eq!(
        "worker-hook-cli".parse::<RuleId>(),
        Ok(RuleId::WorkerHookCli)
    );
}

#[test]
fn a_worker_or_an_explorer_never_writes_the_backlog_through_the_cli() {
    let denied = Some(RuleId::WorkerBacklogCli);
    let table: &[(&str, Option<RuleId>)] = &[
        ("headwork backlog add headwork \"x\"", denied),
        ("headwork backlog done 3 --note x", denied),
        ("headwork backlog start 3", denied),
        ("headwork backlog cancel 3 --reason x", denied),
        ("headwork backlog block 3 --reason event --note x", denied),
        ("headwork backlog unblock 3", denied),
        ("headwork backlog reopen 3", denied),
        ("headwork backlog edit 3 --text y", denied),
        ("headwork backlog import --dry-run", denied),
        ("headwork backlog export", denied),
        ("headwork todo done 3", denied),
        (
            "C:/Users/User/.local/bin/headwork.exe backlog cancel 3",
            denied,
        ),
        ("cargo run -p headwork -- backlog done 3", denied),
        ("headwork.exe backlog done 3", denied),
        ("headworkw backlog start 3", denied),
        (
            "headworkw.exe backlog block 3 --reason event --note x",
            denied,
        ),
        ("~/.local/bin/headwork.exe backlog reopen 3", denied),
        ("~/.local/bin/headworkw.exe backlog cancel 3", denied),
        (
            "C:/Users/User/.local/bin/headworkw.exe backlog edit 3 --text y",
            denied,
        ),
        ("~/.local/bin/headwork.exe backlog list", None),
        ("headworkw.exe backlog list --json", None),
        (
            "env -u HEADWORK_ROLE headwork backlog done 3",
            Some(RuleId::WorkerAdmin),
        ),
        (
            "HEADWORK_ROLE= headwork backlog done 3",
            Some(RuleId::WorkerAdmin),
        ),
        (
            "HEADWORK_ROLE=x headwork backlog cancel 3",
            Some(RuleId::WorkerAdmin),
        ),
        ("headwork backlog --project x done 3", denied),
        ("headwork backlog --owner user cancel 3", denied),
        ("headwork backlog --status all reopen 3", denied),
        ("headwork backlog --status=all done 3", denied),
        ("headwork backlog --json --state open start 3", denied),
        ("headwork backlog frobnicate 3", denied),
        ("headwork backlog --project x", None),
        ("headwork backlog --epic 842", None),
        ("headwork backlog --epic 842 --json --status all", None),
        ("headwork backlog --epic 842 done 3", denied),
        ("headwork backlog --status=all --owner user --json", None),
        ("headwork backlog --project x list --status blocked", None),
        ("bash -c \"headwork backlog done 3\"", denied),
        ("echo $(headwork backlog done 3)", denied),
        ("\"$HEADWORK_EXE\" backlog done 3", denied),
        ("$HEADWORK_EXE backlog done 3", denied),
        ("${HEADWORK_EXE} backlog done 3", denied),
        ("\"${HEADWORK_EXE}\" backlog cancel 3", denied),
        ("\"$HEADWORK_EXE\" backlog list", None),
        ("xargs headwork backlog done 3", None),
        ("${x:-$(headwork backlog done 3)}", denied),
        ("echo ${x:-$(headwork backlog done 3)}", denied),
        ("cd x && headwork backlog start 3", denied),
        ("headwork backlog", None),
        ("headwork backlog list --status blocked", None),
        ("headwork backlog --json", None),
        ("headwork backlog list --project headwork --json", None),
        ("echo headwork backlog done 3", None),
        ("headwork board", None),
    ];
    let explorer = Scope {
        explorer: true,
        ..worker("sand")
    };
    for scope in [worker("sand"), explorer] {
        for (command, expected) in table {
            let rule = match check_tool(&scope, &bash(command)) {
                Decision::Allow | Decision::Rewrite(_) => None,
                Decision::Deny(verdict) => Some(verdict.rule),
            };
            assert_eq!(rule, *expected, "{command}");
        }
    }
}

#[test]
fn the_backlog_cli_rule_opens_help_and_output_show_and_no_write() {
    let denied = Some(RuleId::WorkerBacklogCli);
    let table: &[(&str, Option<RuleId>)] = &[
        ("headwork backlog done --help", None),
        ("headwork backlog edit 3 -h", None),
        ("headwork backlog --help", None),
        ("headwork backlog frobnicate --help", None),
        ("headwork backlog edit 3 --json --help", None),
        ("headwork backlog edit 3 --append x --help", None),
        ("headwork backlog edit 3 --append=x --help", None),
        ("headwork backlog help", None),
        ("headwork backlog help edit", None),
        ("headwork todo help done", None),
        ("headwork backlog output show 7", None),
        ("headwork backlog output --json show 7", None),
        ("headwork backlog output add --help", None),
        ("headwork backlog output remove 7", denied),
        ("headwork backlog edit 5 --append \"see --help\"", denied),
        ("headwork backlog edit 5 --append --help", denied),
        ("headwork backlog edit 5 --text -h", denied),
        ("headwork backlog done 3 -- --help", denied),
        ("headwork backlog done 3 # --help", denied),
        (
            "headwork backlog done 3 && headwork backlog done --help",
            denied,
        ),
        ("headwork backlog --project help done 3", denied),
        ("headwork backlog edit 3 --text help", denied),
    ];
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&worker("sand"), &bash(command))),
            *expected,
            "{command}"
        );
    }
}

#[test]
fn the_backlog_cli_rule_stays_quiet_on_a_command_over_a_sandbox_home_only() {
    let denied = Some(RuleId::WorkerBacklogCli);
    let table: &[(&str, Option<RuleId>)] = &[
        (
            "HEADWORK_HOME=target/headwork-dev/demo headwork backlog done 3",
            None,
        ),
        (
            "HEADWORK_HOME=/w/target/headwork-dev/demo headwork backlog add demo \"x\"",
            None,
        ),
        (
            "env HEADWORK_HOME=target/headwork-dev/demo target/debug/headwork backlog start 3",
            None,
        ),
        (
            "HEADWORK_HOME=target/headwork-dev/a headwork backlog done 3; HEADWORK_HOME=target/headwork-dev/b headwork backlog done 4",
            None,
        ),
        (
            "HEADWORK_HOME=target/headwork-dev/demo headwork board; headwork backlog done 3",
            denied,
        ),
        (
            "HEADWORK_HOME=target/headwork-dev/demo headwork board && cd x && headwork backlog start 3",
            denied,
        ),
        (
            "HEADWORK_HOME=/tmp/h headwork backlog done 3",
            Some(RuleId::WorkerAdmin),
        ),
        (
            "HEADWORK_HOME=target/headwork-dev/demo HEADWORK_HOME=/tmp/h headwork backlog done 3",
            Some(RuleId::WorkerAdmin),
        ),
        (
            "$env:HEADWORK_HOME = 'target/headwork-dev/demo'; headwork backlog done 3",
            Some(RuleId::WorkerAdmin),
        ),
    ];
    let explorer = Scope {
        explorer: true,
        ..worker("sand")
    };
    for scope in [worker("sand"), explorer] {
        for (command, expected) in table {
            assert_eq!(
                rule(&check_tool(&scope, &bash(command))),
                *expected,
                "{command}"
            );
        }
    }
}

#[test]
fn only_a_plain_braced_name_is_one_word_so_commands_inside_an_expansion_are_seen() {
    let rule = |command: &str| match check_tool(&worker("sand"), &bash(command)) {
        Decision::Allow | Decision::Rewrite(_) => None,
        Decision::Deny(verdict) => Some(verdict.rule),
    };
    assert_eq!(
        rule("echo ${x:-$(git push --force)}"),
        Some(RuleId::WorkerForcePush)
    );
    assert_eq!(
        rule("${x:-$(headwork backlog done 3)}"),
        Some(RuleId::WorkerBacklogCli)
    );
    assert_eq!(
        rule("${HEADWORK_EXE} backlog done 3"),
        Some(RuleId::WorkerBacklogCli)
    );
    assert_eq!(rule("echo ${HOME}/x"), None, "a plain name is one word");
    for hidden in [
        "echo ${#x}; git push --force",
        "${!x}; git push --force",
        "echo ${x; git push --force",
        "echo ${a:-${b}}; git push --force",
        "echo ${x:-'}'}; git push --force",
        "echo ${x:-\"}\"}; git push --force",
        "echo ${x:-\\}}; git push --force",
        "echo ${x:-'a}; git push --force",
    ] {
        assert_eq!(rule(hidden), Some(RuleId::WorkerForcePush), "{hidden}");
    }
}

#[test]
fn a_merge_ask_task_may_not_merge_before_the_review_answer() {
    let rule_of = |scope: &Scope, command: &str| match check_tool(scope, &bash(command)) {
        Decision::Allow | Decision::Rewrite(_) => None,
        Decision::Deny(verdict) => Some(verdict.rule),
    };
    let refused = Some(RuleId::MergeAskUnanswered);
    let mut waiting = worker("sand");
    waiting.merge_ask = MergeAsk::Unanswered;
    let table = [
        ("gh pr merge 5 --squash", refused),
        ("gh -R o/r pr merge", refused),
        ("cd x && gh pr merge 5", refused),
        ("gh pr view 5", None),
        ("gh pr create --title t", None),
        ("echo gh pr merge 5", None),
    ];
    for (command, expected) in table {
        assert_eq!(rule_of(&waiting, command), expected, "{command}");
    }
    let mut unread = worker("sand");
    unread.merge_ask = MergeAsk::Unread("database is locked".to_owned());
    assert_eq!(rule_of(&unread, "gh pr merge 5"), refused);
    assert_eq!(rule_of(&unread, "gh pr view 5"), None);
    assert_eq!(rule_of(&worker("sand"), "gh pr merge 5"), None);
}

#[test]
fn an_ask_task_may_not_run_the_delivery_command_without_no_merge() {
    let rule_of = |scope: &Scope, command: &str| match check_tool(scope, &bash(command)) {
        Decision::Allow | Decision::Rewrite(_) => None,
        Decision::Deny(verdict) => Some(verdict.rule),
    };
    let refused = Some(RuleId::MergeAskUnanswered);
    let mut waiting = worker("sand");
    waiting.deliver_command = Some("scripts/ship.sh".to_owned());
    waiting.merge_ask = MergeAsk::Unanswered;
    let table = [
        ("scripts/ship.sh \"feat: x\"", refused),
        ("bash scripts/ship.sh \"feat: x\"", refused),
        ("bash ./scripts/ship.sh", refused),
        ("cd x && scripts/ship.sh msg", refused),
        ("scripts/ship.sh --no-merge \"feat: x\"", None),
        ("bash scripts/ship.sh --no-merge msg", None),
        ("bash scripts/other.sh", None),
        ("echo scripts/ship.sh", None),
    ];
    for (command, expected) in table {
        assert_eq!(rule_of(&waiting, command), expected, "{command}");
    }
    let mut unread = waiting;
    unread.merge_ask = MergeAsk::Unread("database is locked".to_owned());
    assert_eq!(rule_of(&unread, "scripts/ship.sh msg"), refused);
    let mut auto = worker("sand");
    auto.deliver_command = Some("scripts/ship.sh".to_owned());
    assert_eq!(
        rule_of(&auto, "scripts/ship.sh msg"),
        None,
        "an auto task merges"
    );
    assert_eq!(
        rule_of(&worker("sand"), "scripts/ship.sh msg"),
        None,
        "a project with no delivery command has no such merge"
    );
}

fn enforced_by_mode() -> Vec<RuleId> {
    RuleId::ALL
        .iter()
        .copied()
        .filter(|rule| rule.mode() == headwork_core::vocabulary::RuleMode::Enforce)
        .collect()
}

#[test]
fn a_worker_never_forges_its_identity_or_runs_the_mcp_server_from_its_shell() {
    let denied = Some(RuleId::WorkerAdmin);
    let table: &[(&str, Option<RuleId>)] = &[
        ("headwork mcp", denied),
        ("headwork mcp --serve", denied),
        (
            "echo '{}' | HEADWORK_ROLE=orchestrator headwork mcp --serve",
            denied,
        ),
        ("HEADWORK_SESSION=abc headwork board", denied),
        ("headwork_session=abc headwork board", denied),
        ("env -u HEADWORK_SESSION headwork backlog done 3", denied),
        ("env -i headwork board", denied),
        ("env --unset=HEADWORK_HOME headwork board", denied),
        (
            "HEADWORK_HOME=/tmp/x cargo run -p headwork -- board",
            denied,
        ),
        ("export HEADWORK_SESSION=abc", denied),
        ("unset HEADWORK_ROLE", denied),
        (
            "bash -c \"HEADWORK_ROLE=orchestrator headwork mcp --serve\"",
            denied,
        ),
        ("HEADWORK_SESSION=abc bash -c 'headwork board'", denied),
        ("HEADWORK_SESSION=abc; headwork mcp --serve", denied),
        ("HEADWORK_SESSION=abc", denied),
        ("time HEADWORK_ROLE=orchestrator headwork mcp", denied),
        ("read -r HEADWORK_SESSION <<< abc", denied),
        ("printf -v HEADWORK_SESSION abc", denied),
        ("declare -x HEADWORK_SESSION=abc", denied),
        ("typeset HEADWORK_ROLE=x", denied),
        ("readonly HEADWORK_HOME=/x", denied),
        ("local HEADWORK_SESSION=abc", denied),
        ("let HEADWORK_ROLE=1", denied),
        ("export -n HEADWORK_SESSION", denied),
        ("env --unset HEADWORK_SESSION headwork board", denied),
        ("env -vu HEADWORK_SESSION headwork backlog done 3", denied),
        ("env -iu X headwork board", denied),
        ("exec -a x headwork mcp", denied),
        ("env -S 'HEADWORK_SESSION=x headwork board'", denied),
        ("env -S 'FOO=1 headwork board'", denied),
        ("env --split-string='headwork mcp'", denied),
        ("export HEADWORK_HOME=/tmp/h && headwork board", denied),
        ("env --argv0 x headwork mcp", denied),
        ("headwork mcp-missing", None),
        ("headwork mcp --help", None),
        ("headwork board", None),
        ("HEADWORK_GATE_OFF=1 ls", None),
        ("HEADWORK_HOME=/tmp/x cargo fmt -p headwork", None),
        ("echo $HEADWORK_SESSION", None),
        ("export FOO=1", None),
        ("FOO=1; headwork board", None),
        ("x=$(git rev-parse HEAD)", None),
        ("printf '%s' hello", None),
    ];
    let scope = worker("sand");
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command}"
        );
    }
}

#[test]
fn a_worker_never_hides_a_headwork_command_in_a_launcher_a_bare_cargo_run_or_a_stdin_shell() {
    let denied = Some(RuleId::WorkerAdmin);
    let table: &[(&str, Option<RuleId>)] = &[
        ("cmd //c headwork close other-task", denied),
        ("cmd /c \"headwork spawn demo x b.md\"", denied),
        (
            "powershell -NoProfile -Command \"headwork spawn demo x b.md\"",
            denied,
        ),
        ("pwsh -c 'HEADWORK_SESSION=x headwork board'", denied),
        ("cargo run -p headwork spawn p s brief", denied),
        (
            "HEADWORK_SESSION= cargo run -p headwork backlog done 3",
            denied,
        ),
        ("cargo run --release -p headwork --features x mcp", denied),
        (
            "HEADWORK_SESSION= bash <<'EOF'
headwork backlog done 3
EOF",
            denied,
        ),
        ("echo 'headwork mcp' | bash", denied),
        ("echo 'headwork mcp' | bash -s x", denied),
        ("echo 'headwork mcp' | sh -", denied),
        ("cmd //c headwork close me-sim-sand", None),
        ("cargo run -p headwork board", None),
        ("cargo run -p other spawn", None),
        ("cargo run --example demo spawn", None),
        ("echo 'ls' | bash", None),
        ("echo headwork | bash scripts/tidy.sh", None),
    ];
    let scope = worker("sand");
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command}"
        );
    }
}

#[test]
fn a_hidden_worker_admin_deny_is_not_masked_by_a_shadow_rule_of_the_same_line() {
    let scope = Scope {
        enforced: enforced_by_mode(),
        ..worker("sand")
    };
    assert_eq!(
        rule(&check_tool(&scope, &bash("cargo check && headwork mcp"))),
        Some(RuleId::WorkerAdmin)
    );
}

#[test]
fn identity_rules_are_enforced_by_their_mode() {
    use headwork_core::vocabulary::RuleMode;
    assert_eq!(RuleId::WorkerAdmin.mode(), RuleMode::Enforce);
    assert_eq!(RuleId::WorkerHookCli.mode(), RuleMode::Enforce);
}

#[test]
fn changed_env_lists_the_variables_a_command_sets_or_removes() {
    use headwork_core::guard::shell::commands;
    let envs = |line: &str| -> Vec<(String, Vec<String>)> {
        commands(line)
            .iter()
            .map(|command| (command.program().to_owned(), command.changed_env().to_vec()))
            .collect()
    };
    let strings = |names: &[&str]| {
        names
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        envs("A=1 env -u B --unset=C -uD E=2 prog"),
        [("prog".to_owned(), strings(&["A", "B", "C", "D", "E"]))]
    );
    assert_eq!(envs("env -i prog"), [("prog".to_owned(), strings(&["*"]))]);
    assert_eq!(envs("sudo -u bob prog"), [("prog".to_owned(), Vec::new())]);
    assert_eq!(
        envs("X=1 bash -c \"Y=2 prog\""),
        [("prog".to_owned(), strings(&["X", "Y"]))]
    );
    assert_eq!(
        envs("HEADWORK_SESSION=abc"),
        [(String::new(), strings(&["HEADWORK_SESSION"]))]
    );
    assert_eq!(
        envs("time A=1 prog"),
        [("prog".to_owned(), strings(&["A"]))]
    );
    assert_eq!(
        envs("env -vu A -iuB prog"),
        [("prog".to_owned(), strings(&["A", "*", "B"]))]
    );
    assert_eq!(
        envs("env -S 'A=1 prog x' y"),
        [("prog".to_owned(), strings(&["*", "A"]))]
    );
    assert_eq!(envs("exec -a name prog"), [("prog".to_owned(), Vec::new())]);
    assert_eq!(
        envs("X=1 cmd /c \"Y=2 prog\""),
        [("prog".to_owned(), strings(&["X", "Y"]))]
    );
}

fn check_worker_bash(table: &[(&str, Option<RuleId>)]) {
    let scope = worker("sand");
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command}"
        );
    }
}

fn nested_bash_c(levels: usize, inner: &str) -> String {
    (0..levels).fold(inner.to_owned(), |script, _| {
        format!("bash -c '{}'", script.replace('\'', r"'\''"))
    })
}

#[test]
fn a_worker_never_hides_a_headwork_command_in_a_shell_option_cluster_or_a_valued_stdin_shell() {
    let denied = Some(RuleId::WorkerAdmin);
    check_worker_bash(&[
        ("bash -lc 'headwork spawn demo x b.md'", denied),
        ("bash -ec 'headwork spawn demo x b.md'", denied),
        ("sh -xc 'headwork spawn demo x b.md'", denied),
        ("bash -cl 'headwork mcp'", denied),
        ("bash -o pipefail -c 'headwork mcp'", denied),
        (
            "echo 'headwork spawn demo x b.md' | bash -o pipefail",
            denied,
        ),
        (
            "echo 'headwork spawn demo x b.md' | bash -O extglob",
            denied,
        ),
        ("echo 'headwork spawn demo x b.md' | bash +x", denied),
        ("echo 'headwork spawn demo x b.md' | sh -o errexit", denied),
        ("echo 'headwork mcp' | bash --rcfile x.rc", denied),
        (
            "echo 'headwork spawn demo x b.md' | pwsh -Command -",
            denied,
        ),
        (
            "echo 'headwork spawn demo x b.md' | powershell -File -",
            denied,
        ),
        ("bash -lc 'cargo fmt'", None),
        ("bash --version; headwork board", None),
        ("bash --help && headwork board", None),
        ("bash -o pipefail scripts/tidy.sh headwork", None),
    ]);
}

#[test]
fn a_launcher_nested_past_the_depth_cap_is_refused() {
    let denied = Some(RuleId::WorkerAdmin);
    let five_bash = nested_bash_c(5, "headwork mcp");
    let five_bash_harmless = nested_bash_c(5, "ls");
    let three_bash = nested_bash_c(3, "ls");
    check_worker_bash(&[
        (
            "cmd //c cmd //c cmd //c cmd //c cmd //c headwork mcp",
            denied,
        ),
        ("cmd //c cmd //c cmd //c cmd //c cmd //c ls", denied),
        (&five_bash, denied),
        (&five_bash_harmless, denied),
        ("cmd //c cmd //c cmd //c ls", None),
        (&three_bash, None),
    ]);
}

#[test]
fn a_launched_command_line_keeps_its_backslashes_and_loses_cmd_carets() {
    let denied = Some(RuleId::WorkerAdmin);
    check_worker_bash(&[
        (
            r#"cmd //c "C:\Users\User\.local\bin\headwork.exe close other-task""#,
            denied,
        ),
        (r#"cmd //c bash -c "headwork spawn demo x b.md""#, denied),
        ("cmd /c head^work mcp", denied),
        (r#"cmd /c "head^work spawn demo x b.md""#, denied),
        (
            r#"cmd //c "C:\Users\User\.local\bin\headwork.exe close me-sim-sand""#,
            None,
        ),
    ]);
}

#[test]
fn a_worker_never_encodes_a_powershell_script() {
    let denied = Some(RuleId::WorkerAdmin);
    check_worker_bash(&[
        ("pwsh -EncodedCommand aABlAGEAZAB3AG8AcgBrAA==", denied),
        ("powershell -enc aABlAGEAZAB3AG8AcgBrAA==", denied),
        (
            "powershell.exe -NoProfile -ec aABlAGEAZAB3AG8AcgBrAA==",
            denied,
        ),
        ("pwsh -e aABlAGEAZAB3AG8AcgBrAA==", denied),
        (
            "powershell -ExecutionPolicy Bypass -EncodedCommand aABlAGEAZAB3AG8AcgBrAA==",
            denied,
        ),
        ("pwsh -ex Bypass -ec aABlAGEAZAB3AG8AcgBrAA==", denied),
        (
            "powershell -WindowStyle Hidden -enc aABlAGEAZAB3AG8AcgBrAA==",
            denied,
        ),
        (
            "powershell -nop -exec bypass -enc aABlAGEAZAB3AG8AcgBrAA==",
            denied,
        ),
        (
            "powershell -win hidden -enc aABlAGEAZAB3AG8AcgBrAA==",
            denied,
        ),
        (
            "powershell -exe bypass -enc aABlAGEAZAB3AG8AcgBrAA==",
            denied,
        ),
        ("pwsh -ex Bypass -Command 'cargo fmt'", None),
        ("powershell -ex Bypass -Command 'cargo fmt'", None),
    ]);
}

#[test]
fn cargo_global_options_before_run_hide_no_headwork_command() {
    let denied = Some(RuleId::WorkerAdmin);
    check_worker_bash(&[
        ("cargo --color always run -p headwork -- mcp", denied),
        ("cargo -C dir run -p headwork spawn p s b", denied),
        ("cargo --config k=v run -p headwork -- mcp", denied),
        ("cargo +stable -Z x run -p headwork -- mcp", denied),
        (
            "cargo --manifest-path Cargo.toml run -p headwork -- mcp",
            denied,
        ),
        (
            "cargo run --lockfile-path x -p headwork -- spawn p s b",
            denied,
        ),
        (
            "cargo --lockfile-path x run -p headwork -- spawn p s b",
            denied,
        ),
        ("cargo --color always run -p headwork -- board", None),
        ("cargo -C dir run -p other -- spawn", None),
    ]);
}

#[test]
fn a_worker_line_never_writes_the_session_or_role_whatever_the_program() {
    let denied = Some(RuleId::WorkerAdmin);
    check_worker_bash(&[
        ("HEADWORK_SESSION=abc nice headwork mcp", denied),
        ("HEADWORK_SESSION=abc nice -n 5 headwork board", denied),
        ("HEADWORK_SESSION=abc timeout 5 headwork board", denied),
        (
            "HEADWORK_SESSION=abc timeout -s KILL -k 3 5 headwork board",
            denied,
        ),
        ("HEADWORK_ROLE=orchestrator winpty headwork board", denied),
        ("HEADWORK_SESSION=abc python run.py", denied),
        ("env -u HEADWORK_SESSION python run.py", denied),
        (
            r#"cmd //c "set HEADWORK_SESSION=abc&& headwork backlog cancel 3""#,
            denied,
        ),
        (
            r#"powershell -Command '$env:HEADWORK_SESSION="abc"; headwork backlog cancel 3'"#,
            denied,
        ),
        (
            r#"python -c "import os; os.environ['HEADWORK_SESSION'] = 'x'; os.system('headwork board')""#,
            denied,
        ),
        ("echo ${HEADWORK_SESSION:=abc}", denied),
        ("cmd /c set HEAD^WORK_SESSION=abc", denied),
        ("nice headwork spawn demo x b.md", denied),
        ("ionice -c 3 -n 7 headwork spawn demo x b.md", denied),
        ("stdbuf -o L headwork spawn demo x b.md", denied),
        ("stdbuf -oL headwork spawn demo x b.md", denied),
        ("setsid headwork spawn demo x b.md", denied),
        ("timeout 30 headwork mcp", denied),
        ("chrt -f 10 headwork mcp", denied),
        ("taskset -c 0-3 headwork mcp", denied),
        ("env -P /usr/bin headwork mcp", denied),
        ("echo $HEADWORK_SESSION", None),
        ("grep -rn HEADWORK_SESSION crates", None),
        (r#"[ "$HEADWORK_SESSION" = abc ] && headwork board"#, None),
        (r#"test "${HEADWORK_ROLE}" == worker"#, None),
        ("nice -n 10 cargo fmt", None),
        ("timeout 5 headwork board", None),
        ("sudo -P ls", None),
    ]);
}

#[test]
fn the_review_header_ignores_case_and_padding_only() {
    use headwork_core::guard::ask::is_review_header;
    assert!(is_review_header(" REVIEW "), "padded");
    assert!(is_review_header("merge"), "the merge ask");
    assert!(!is_review_header("Reviews"), "longer");
    assert!(!is_review_header(""), "empty");
}

#[test]
fn stop_with_comments_of_the_user() {
    let base = StopFacts {
        role: Role::Worker,
        task: Some(TaskState::InReview),
        blocked_in_row: 0,
        asked: false,
        reported: false,
        reported_done: false,
        close_refusal: None,
        keep: false,
        cause: &StuckCause::NothingPending,
        live_part: false,
        merge: MergeMode::Auto,
        background_live: false,
        ask_open: false,
        review_part: false,
        stalled_part: None,
        merged_pr: false,
        reviewer_busy: false,
        waiting_on: None,
        wait_running: true,
        new_comments: None,
        unanswered_comments: 0,
        last_message: Some("Waiting for the merge."),
    };
    assert_eq!(stop(base), None, "a watched in_review worker may stop");
    let new = StopFacts {
        new_comments: Some("PR #3 comment from Ivan091 (pr_reply 9):\nrename it"),
        unanswered_comments: 1,
        ..base
    };
    let decision = check_stop(&new);
    assert_eq!(rule(&decision), Some(RuleId::StopPrComment));
    assert!(
        decision
            .verdict()
            .is_some_and(|verdict| verdict.reason.contains("pr_reply 9")),
        "the refusal lists the comment: {decision:?}"
    );
    let delivered = StopFacts {
        new_comments: None,
        unanswered_comments: 2,
        ..base
    };
    assert_eq!(
        stop(delivered),
        Some(RuleId::StopUnfinished),
        "an unanswered comment is work left, a running wait or not"
    );
    for (facts, want, what) in [
        (
            StopFacts {
                asked: true,
                ..delivered
            },
            None,
            "a worker that asked the user may stop",
        ),
        (
            StopFacts { keep: true, ..new },
            Some(RuleId::StopPrComment),
            "a keep task still gets its comments",
        ),
        (
            StopFacts {
                keep: true,
                ..delivered
            },
            Some(RuleId::StopUnfinished),
            "a keep task answers a delivered comment before it stops",
        ),
        (
            StopFacts {
                role: Role::Worker,
                task: None,
                ..new
            },
            None,
            "no task",
        ),
        (
            StopFacts {
                task: Some(TaskState::Merged),
                ..new
            },
            Some(RuleId::StopPrComment),
            "a merged task still answers",
        ),
        (
            StopFacts {
                blocked_in_row: MAX_BLOCKS,
                ..new
            },
            None,
            "the block limit",
        ),
    ] {
        assert_eq!(stop(facts), want, "{what}");
    }
}

#[test]
#[expect(clippy::too_many_lines, reason = "one table of every raw comment case")]
fn raw_pull_request_comments_are_refused_for_pr_reply() {
    let rule_of = |scope: &Scope, command: &str| match check_tool(scope, &bash(command)) {
        Decision::Allow | Decision::Rewrite(_) => None,
        Decision::Deny(verdict) => Some(verdict.rule),
    };
    let refused = Some(RuleId::PrCommentRaw);
    let sand = worker("sand");
    let table = [
        ("gh pr comment 5 --body hi", refused),
        ("gh pr comment 5 -F body.md", refused),
        ("gh -R o/r pr comment 5 -b hi", refused),
        ("gh pr review 5 --comment -b hi", refused),
        ("gh pr review 5 --approve", refused),
        ("gh api repos/o/r/issues/5/comments -f body=hi", refused),
        (
            "gh api -X POST repos/o/r/pulls/5/comments -f body=hi",
            refused,
        ),
        (
            "gh api --method POST /repos/o/r/pulls/5/comments/9/replies -f body=hi",
            refused,
        ),
        (
            "gh api graphql -f query='mutation { addPullRequestReviewThreadReply(input: {}) { clientMutationId } }'",
            refused,
        ),
        (
            "gh api graphql -f query='mutation { resolveReviewThread(input: {threadId: \"x\"}) { clientMutationId } }'",
            refused,
        ),
        (
            "gh api graphql -f query='mutation { addComment(input: {}) { clientMutationId } }'",
            refused,
        ),
        (
            "gh api graphql -f query='mutation { addPullRequestReviewComment(input: {}) { clientMutationId } }'",
            refused,
        ),
        (
            "gh api repos/o/r/pulls/5/reviews -f event=COMMENT -f body=hi",
            refused,
        ),
        (
            "gh api -X POST /repos/o/r/pulls/5/reviews -f body=hi",
            refused,
        ),
        ("gh api repos/o/r/pulls/5/reviews", None),
        ("gh api -X GET repos/o/r/pulls/5/reviews", None),
        ("gh api repos/o/r/issues/5/comments -fbody=hi", refused),
        (
            "gh api repos/o/r/issues/5/comments --raw-field=body=hi",
            refused,
        ),
        (
            "gh api repos/o/r/issues/5/comments --field body=hi",
            refused,
        ),
        (
            "gh api -H 'Accept: x' -f body=hi repos/o/r/issues/5/comments",
            refused,
        ),
        ("gh api -XPOST repos/o/r/issues/5/comments", refused),
        ("gh api --method=POST repos/o/r/issues/5/comments", refused),
        ("gh issue comment 5 --body hi", refused),
        ("gh pr close 5 --comment bye", refused),
        ("gh pr close 5 -c bye", refused),
        ("gh pr close 5", None),
        ("gh pr view 5 -c", None),
        ("gh issue view 5", None),
        ("gh api repos/o/r/issues/5/comments", None),
        (
            "gh api -X GET repos/o/r/pulls/5/comments -f per_page=100",
            None,
        ),
        (
            concat!(
                "gh api graphql -f query='{ repository(owner: \"o\", name: \"r\") { pullRequest(number: 5) { ",
                "comments(first: 5) { nodes { body } } } } }'"
            ),
            None,
        ),
        ("gh api repos/o/r/pulls/5", None),
        ("gh api repos/o/r/pulls/5 -X PATCH -f title=t", None),
        ("gh pr view 5 --comments", None),
        ("gh pr create --title t", None),
        ("gh pr checks 5", None),
        ("echo gh pr comment 5", None),
    ];
    for (command, expected) in table {
        assert_eq!(rule_of(&sand, command), expected, "{command}");
    }
    assert_eq!(
        rule_of(&Scope::default(), "gh pr comment 5 --body hi"),
        None,
        "an unmanaged session is never refused"
    );
    let decision = check_tool(&sand, &bash("gh pr comment 5 --body hi"));
    assert!(
        decision
            .verdict()
            .is_some_and(|verdict| verdict.reason.contains("pr_reply")),
        "the refusal names the tool: {decision:?}"
    );
    assert_eq!(
        RuleId::PrCommentRaw.mode(),
        headwork_core::vocabulary::RuleMode::Enforce,
        "a raw reply is refused, not read as a new comment of the user's"
    );
}

#[test]
fn an_unanswered_comment_holds_a_merge_on_auto_like_a_review_ask() {
    let mut commented = worker("sand");
    commented.merge_ask = MergeAsk::Comments(2);
    let decision = check_tool(&commented, &bash("gh pr merge 5 --squash"));
    assert!(
        matches!(&decision, Decision::Deny(verdict)
            if verdict.rule == RuleId::MergeAutoComment && verdict.reason.contains('2')),
        "{decision:?}"
    );
    assert_eq!(
        check_tool(&commented, &bash("gh pr view 5")),
        Decision::Allow,
        "reading is allowed"
    );
}

#[test]
fn an_enforced_heavy_line_is_rewritten_into_one_gated_command() {
    let scope = Scope {
        enforced: vec![RuleId::HeavyUngated],
        ..worker("sand")
    };
    let rewritten = |command: &str| match check_tool(&scope, &bash(command)) {
        Decision::Rewrite(rewrite) => Some((rewrite.rule, rewrite.command)),
        Decision::Allow | Decision::Deny(_) => None,
    };
    let table: &[(&str, &str)] = &[
        (
            "cargo test",
            "headwork gate run cpu -- bash -c 'cargo test'",
        ),
        (
            "cd crates/core && cargo test -p headwork-core",
            "headwork gate run cpu -- bash -c 'cd crates/core && cargo test -p headwork-core'",
        ),
        (
            "cargo fmt && cargo build && echo done",
            "headwork gate run cpu -- bash -c 'cargo fmt && cargo build && echo done'",
        ),
        (
            "cargo test -- 'it works'",
            r"headwork gate run cpu -- bash -c 'cargo test -- '\''it works'\'''",
        ),
        (
            "cargo test -- \"$(git rev-parse HEAD)\"",
            "headwork gate run cpu -- bash -c 'cargo test -- \"$(git rev-parse HEAD)\"'",
        ),
        (
            "cargo test <<EOF\nline\nEOF",
            "headwork gate run cpu -- bash -c 'cargo test <<EOF\nline\nEOF'",
        ),
        (
            "bash scripts/check.sh --quick",
            "headwork gate run cpu -- bash -c 'bash scripts/check.sh --quick'",
        ),
        (
            "headwork gate run cpu -- cargo test && cargo build",
            "headwork gate run cpu -- bash -c 'headwork gate run cpu -- cargo test && cargo build'",
        ),
    ];
    for (command, want) in table {
        assert_eq!(
            rewritten(command),
            Some((RuleId::HeavyUngated, (*want).to_owned())),
            "{command}"
        );
    }
    for command in [
        "headwork gate run cpu -- cargo test",
        "bash scripts/heavy.sh cargo test",
        "cargo fmt",
        "bash scripts/check.sh --help",
        "scripts/check.sh -h",
    ] {
        assert_eq!(rewritten(command), None, "{command} stays as it is");
    }
    assert_eq!(
        rule(&check_tool(
            &scope,
            &bash("cargo test && git push --force origin master")
        )),
        Some(RuleId::WorkerDefaultBranch),
        "another rule's deny wins"
    );
}

#[test]
#[expect(clippy::too_many_lines, reason = "one table of every stop case")]
fn stop_after_reporting_done() {
    let reported = StopFacts {
        reported: true,
        reported_done: true,
        last_message: Some("Done."),
        ..worker_facts()
    };
    let refused = Some("a job still runs");
    let table: &[(StopFacts<'_>, bool, Option<RuleId>, &str)] = &[
        (reported, true, None, "a clean stop closes the task"),
        (
            StopFacts {
                close_refusal: refused,
                ..reported
            },
            false,
            Some(RuleId::StopReportedDone),
            "a refused close denies the stop",
        ),
        (
            StopFacts {
                close_refusal: refused,
                blocked_in_row: MAX_BLOCKS,
                ..reported
            },
            false,
            None,
            "the block limit lets it stop",
        ),
        (
            StopFacts {
                reported_done: false,
                ..reported
            },
            false,
            Some(RuleId::StopUnfinished),
            "a blocked report closes nothing and does not excuse the stop",
        ),
        (
            StopFacts {
                cause: &StuckCause::OwnJob,
                ..reported
            },
            false,
            None,
            "a running job holds the close",
        ),
        (
            StopFacts {
                cause: &StuckCause::LivePart,
                live_part: true,
                ..reported
            },
            false,
            None,
            "a live part holds the close",
        ),
        (
            StopFacts {
                ask_open: true,
                ..reported
            },
            false,
            None,
            "an open ask holds the close",
        ),
        (
            StopFacts {
                asked: true,
                ..reported
            },
            true,
            None,
            "an ask of the turn that is no longer open does not",
        ),
        (
            StopFacts {
                wait_running: true,
                ..reported
            },
            false,
            None,
            "a live wait holds the close",
        ),
        (
            StopFacts {
                background_live: true,
                cause: &StuckCause::BackgroundWait,
                ..reported
            },
            false,
            None,
            "background work holds the close",
        ),
        (
            StopFacts {
                keep: true,
                ..reported
            },
            false,
            None,
            "a keep task never closes",
        ),
        (
            StopFacts {
                last_message: Some("Done, ok?"),
                ..reported
            },
            false,
            Some(RuleId::StopPlainQuestion),
            "a plain question still stops first",
        ),
        (
            StopFacts {
                task: Some(TaskState::InReview),
                ..reported
            },
            false,
            Some(RuleId::StopUnfinished),
            "only a working task closes at the stop",
        ),
    ];
    for (facts, closes, expected, why) in table {
        assert_eq!(closes_on_stop(facts), *closes, "closes: {why}");
        assert_eq!(stop(*facts), *expected, "{why}");
    }
}

#[test]
fn reset_soft_moving_table() {
    let table: &[(&str, Option<RuleId>)] = &[
        (
            "git reset --soft origin/master",
            Some(RuleId::ResetSoftMoving),
        ),
        (
            "git reset -q --soft origin/master",
            Some(RuleId::ResetSoftMoving),
        ),
        (
            "git reset --soft origin/master~1",
            Some(RuleId::ResetSoftMoving),
        ),
        (
            "git reset --soft upstream/main",
            Some(RuleId::ResetSoftMoving),
        ),
        (
            "git reset --soft refs/remotes/origin/master",
            Some(RuleId::ResetSoftMoving),
        ),
        ("git reset --soft '@{u}'", Some(RuleId::ResetSoftMoving)),
        (
            "git reset --soft \"@{upstream}\"",
            Some(RuleId::ResetSoftMoving),
        ),
        ("git reset --soft 'sand@{u}'", Some(RuleId::ResetSoftMoving)),
        (
            "git -C . reset --soft origin/master",
            Some(RuleId::ResetSoftMoving),
        ),
        (
            "git reset --soft \"$(git merge-base HEAD origin/master)\"",
            None,
        ),
        ("git reset --soft HEAD~2", None),
        ("git reset --soft feature/x", None),
        ("git reset --mixed origin/master", None),
        ("git reset origin/master", None),
        ("git reset --soft abc1234", None),
        ("git log origin/master", None),
    ];
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&worker("sand"), &bash(command))),
            *expected,
            "{command}"
        );
    }
    assert_eq!(
        RuleId::ResetSoftMoving.mode(),
        headwork_core::vocabulary::RuleMode::Enforce
    );
}

#[test]
fn a_claude_session_started_from_a_managed_session_loads_the_plugin() {
    let denied = Some(RuleId::ClaudePluginDir);
    let table: &[(&str, Option<RuleId>)] = &[
        ("claude -p 'summarize'", denied),
        ("claude", denied),
        ("claude --model sonnet -p x", denied),
        ("echo x | claude -p y", denied),
        ("bash -c \"claude -p x\"", denied),
        ("claude -p --plugin-dir \"$HEADWORK_PLUGIN_DIR\" x", None),
        ("claude --plugin-dir=S:/h/plugin -p x", None),
        ("claude --version", None),
        ("claude -v", None),
        ("claude --help", None),
        ("claude mcp list", None),
        ("claude plugin list", None),
        ("claude update", None),
        ("echo claude -p x", None),
        ("grep claude docs/design.md", None),
    ];
    for (command, expected) in table {
        let rule = match check_tool(&worker("sand"), &bash(command)) {
            Decision::Allow | Decision::Rewrite(_) => None,
            Decision::Deny(verdict) => {
                if verdict.rule == RuleId::ClaudePluginDir {
                    assert!(
                        verdict
                            .reason
                            .contains("--plugin-dir \"$HEADWORK_PLUGIN_DIR\""),
                        "{command}: {}",
                        verdict.reason
                    );
                }
                Some(verdict.rule)
            }
        };
        assert_eq!(rule, *expected, "{command}");
    }
    for (command, expected) in [
        ("claude -p x", denied),
        ("claude -p x --plugin-dir $env:HEADWORK_PLUGIN_DIR", None),
        ("claude --version", None),
    ] {
        let rule = match check_tool(&desk(), &ToolCall::PowerShell { command }) {
            Decision::Allow | Decision::Rewrite(_) => None,
            Decision::Deny(verdict) => Some(verdict.rule),
        };
        assert_eq!(rule, expected, "PowerShell: {command}");
    }
    assert_eq!(
        "claude-plugin-dir".parse::<RuleId>(),
        Ok(RuleId::ClaudePluginDir)
    );
    assert_eq!(
        RuleId::ClaudePluginDir.mode(),
        headwork_core::vocabulary::RuleMode::Enforce
    );
}

#[test]
fn the_claude_plugin_rule_covers_every_role_shell_and_spelling() {
    let denied = Some(RuleId::ClaudePluginDir);
    let table: &[(&str, Option<RuleId>)] = &[
        ("/usr/bin/claude -p x", denied),
        ("claude.exe -p x", denied),
        ("env FOO=1 claude -p x", denied),
        ("nohup claude -p x", denied),
        ("time claude -p x", denied),
        ("cd sub && claude -p x", denied),
        ("claude -p x -- --plugin-dir y", None),
        ("claude -p x --plugin-dir y", None),
        ("claude mcp add x", None),
    ];
    let rule_of = |scope: &Scope, command: &str| match check_tool(scope, &bash(command)) {
        Decision::Allow | Decision::Rewrite(_) => None,
        Decision::Deny(verdict) => Some(verdict.rule),
    };
    for (command, expected) in table {
        let rule = rule_of(&worker("sand"), command);
        if *command == "claude -p x -- --plugin-dir y" {
            assert_eq!(rule, denied, "{command}: after `--` it is prompt text");
        } else {
            assert_eq!(rule, *expected, "{command}");
        }
    }
    for role in [Role::Console, Role::Desk] {
        let scope = Scope {
            role: Some(role),
            ..worker("sand")
        };
        assert_eq!(rule_of(&scope, "claude -p x"), denied, "{role:?} bash");
        let call = ToolCall::PowerShell {
            command: "claude -p x",
        };
        let rule = match check_tool(&scope, &call) {
            Decision::Deny(verdict) => Some(verdict.rule),
            Decision::Allow | Decision::Rewrite(_) => None,
        };
        assert_eq!(rule, denied, "{role:?} powershell");
    }
    let wide = Scope {
        plugin_machine_wide: true,
        ..worker("sand")
    };
    assert_eq!(
        rule_of(&wide, "claude -p x"),
        None,
        "the machine-wide plugin loads without the flag"
    );
}

#[test]
fn a_session_link_in_a_commit_or_pull_request_text_is_refused() {
    let scope = worker("sand");
    let rule = |command: &str| {
        check_tool(&scope, &bash(command))
            .verdict()
            .map(|verdict| verdict.rule)
    };
    let refused = Some(RuleId::SessionLinkAttribution);
    for command in [
        "git commit -m 'fix: x' -m 'Claude-Session: https://claude.ai/code/session_01ABC'",
        "git add -A && git commit -m \"fix: x\n\nclaude-session: abc\"",
        "git commit -F - <<'EOF'\nfix: x\n\nClaude-Session: https://claude.ai/code/session_01ABC\nEOF",
        "git commit -m \"$(cat <<'EOF'\nfix: x\n\nhttps://claude.ai/code/session_01ABC\nEOF\n)\"",
        "gh pr create --title t --body 'https://claude.ai/code/session_01ABC'",
        "gh pr edit 5 --body \"see https://claude.ai/code/session_01ABC\"",
        "git commit -m x && git push && gh pr create --title t --body-file - <<'EOF'\nhttps://claude.ai/code/session_01\nEOF",
    ] {
        assert_eq!(rule(command), refused, "{command}");
    }
    for command in [
        "git commit -m 'fix: x'",
        "gh pr create --title t --body 'one sentence'",
        "gh pr view 5",
        "echo 'Claude-Session: https://claude.ai/code/session_01ABC'",
        "git log --grep 'claude.ai/code/session_'",
        "cat > notes.md <<'EOF'\nClaude-Session: x\nEOF",
    ] {
        assert_ne!(rule(command), refused, "{command}");
    }
}

#[test]
fn a_session_link_in_a_commit_is_refused_for_every_role() {
    let line = "git commit -m 'fix: x' -m 'Claude-Session: https://claude.ai/code/session_01ABC'";
    for (role, scope) in [
        ("worker", worker("sand")),
        ("console", console()),
        ("desk", desk()),
    ] {
        assert!(
            matches!(check_tool(&scope, &bash(line)), Decision::Deny(_)),
            "{role}"
        );
    }
    assert_eq!(
        check_tool(
            &worker("sand"),
            &bash("git -C . commit --amend -m 'x' -m 'CLAUDE-SESSION: y'")
        )
        .verdict()
        .map(|verdict| verdict.rule),
        Some(RuleId::SessionLinkAttribution),
        "git -C, --amend and a mixed-case trailer"
    );
}

#[test]
fn the_stop_unfinished_refusal_names_await_input() {
    let text = format!("{:?}", check_stop(&worker_facts()));
    assert!(text.contains("`await_input`"), "names the way out: {text}");
}

#[test]
fn the_stop_unfinished_refusal_offers_to_leave_a_pull_request_open_only_when_it_waits_on_one() {
    let text = |waiting_on| {
        format!(
            "{:?}",
            check_stop(&StopFacts {
                waiting_on,
                ..worker_facts()
            })
        )
    };
    let url = "https://github.com/o/r/pull/5";
    let pr = text(Some(WaitTarget::Pr {
        number: 5,
        url,
        merges: Some(true),
    }));
    assert!(pr.contains("`item_block`"), "{pr}");
    for other in [text(None), text(Some(WaitTarget::Job(3)))] {
        assert!(!other.contains("`item_block`"), "{other}");
    }
}

#[test]
fn a_waiting_merge_is_a_merge_for_every_rule_that_refuses_gh_pr_merge() {
    let merge = "headwork wait --checks https://github.com/o/r/pull/5 --merge";
    let held = |ask| Scope {
        merge_ask: ask,
        enforced: RuleId::ALL.to_vec(),
        ..worker("sand")
    };
    let cases = [
        (held(MergeAsk::Clear), None),
        (held(MergeAsk::Unanswered), Some(RuleId::MergeAskUnanswered)),
        (held(MergeAsk::Comments(1)), Some(RuleId::MergeAutoComment)),
        (
            Scope {
                reviewer: true,
                ..held(MergeAsk::Clear)
            },
            Some(RuleId::ReviewerWrite),
        ),
        (
            Scope {
                explorer: true,
                ..held(MergeAsk::Clear)
            },
            Some(RuleId::ExploreWrite),
        ),
        (console(), Some(RuleId::ConsoleGit)),
        (desk_in(ME_SIM), Some(RuleId::DeskGit)),
    ];
    for (scope, expected) in cases {
        for command in [merge, "headwork.exe wait --merge --checks 5"] {
            let found = rule(&check_tool(&scope, &bash(command)));
            assert_eq!(
                found, expected,
                "{command} {:?} {:?}",
                scope.role, scope.merge_ask
            );
        }
    }
    let plain = "headwork wait --checks 5";
    assert_eq!(
        rule(&check_tool(&held(MergeAsk::Unanswered), &bash(plain))),
        None
    );
    assert_eq!(rule(&check_tool(&console(), &bash(plain))), None);
}

#[test]
fn a_sandbox_home_never_decides_a_real_merge() {
    let scope = Scope {
        enforced: RuleId::ALL.to_vec(),
        ..worker("sand")
    };
    let home = "HEADWORK_HOME=target/headwork-dev/demo";
    let cases = [
        (
            format!("{home} headwork wait --checks 5 --merge"),
            Some(RuleId::WorkerAdmin),
        ),
        (
            format!("export {home}; headwork wait --checks 5 --merge"),
            Some(RuleId::WorkerAdmin),
        ),
        (
            "HEADWORK_HOME=/tmp/h headwork wait --checks 5 --merge".to_owned(),
            Some(RuleId::WorkerAdmin),
        ),
        ("headwork wait --checks 5 --merge".to_owned(), None),
        ("headwork wait --checks 5".to_owned(), None),
    ];
    for (command, expected) in cases {
        assert_eq!(
            rule(&check_tool(&scope, &bash(&command))),
            expected,
            "{command}"
        );
    }
}

#[test]
fn a_raw_release_dispatch_is_refused_for_every_session_kind() {
    let refused = Some(RuleId::ReleaseRaw);
    let table: &[(&str, Option<RuleId>)] = &[
        ("gh workflow run release.yml --ref master", refused),
        ("gh workflow run --ref master release.yml", refused),
        ("gh workflow run -r master release", refused),
        ("gh workflow run Release -f a=b", refused),
        ("gh workflow run .github/workflows/release.yml", refused),
        ("gh workflow run release.yml -R Ivan091/headwork", refused),
        ("gh workflow run -Rivan091/Headwork release.yml", refused),
        ("gh -R Ivan091/headwork workflow run release.yml", refused),
        (
            "gh workflow run release.yml --repo=github.com/Ivan091/headwork",
            refused,
        ),
        (
            "gh workflow run release.yml --repo https://github.com/Ivan091/headwork.git",
            refused,
        ),
        (
            "gh api -X POST repos/Ivan091/headwork/actions/workflows/release.yml/dispatches -f ref=master",
            refused,
        ),
        ("gh workflow run release.yml -R Ivan091/me-sim", None),
        (
            "gh api -X POST repos/Ivan091/me-sim/actions/workflows/release.yml/dispatches -f ref=master",
            None,
        ),
        ("gh workflow run gate.yml", None),
        ("gh workflow view release.yml", None),
        ("gh run list --workflow release.yml", None),
        ("gh run watch 5", None),
        ("gh run view 5 --log-failed", None),
        ("gh run rerun 5 --failed", None),
    ];
    let held = Scope {
        enforced: RuleId::ALL.to_vec(),
        ..worker("sand")
    };
    for scope in [held.clone(), console(), desk()] {
        for (command, expected) in table {
            for call in shells(&scope, command) {
                assert_eq!(
                    rule(&check_tool(&scope, &call)),
                    *expected,
                    "{command} as {:?}",
                    scope.role
                );
            }
        }
    }
    assert_eq!(
        rule(&check_tool(
            &held,
            &bash("GH_REPO=Ivan091/me-sim gh workflow run release.yml")
        )),
        None,
        "the environment names another repository"
    );
}

#[test]
fn a_dispatch_that_leaves_the_repository_to_the_folder_is_judged_by_it() {
    let api = "gh api -X POST repos/{owner}/{repo}/actions/workflows/release.yml/dispatches";
    let quoted = "gh api -X POST 'repos/{owner}/{repo}/actions/workflows/release.yml/dispatches'";
    let variable = "gh api -X POST repos/$REPO/actions/workflows/release.yml/dispatches";
    let raw = "gh workflow run release.yml";
    let here = Scope {
        enforced: RuleId::ALL.to_vec(),
        ..worker("sand")
    };
    let elsewhere = Scope {
        other_projects: vec![GuardPath::new(WORKTREE)],
        ..here.clone()
    };
    for command in [api, quoted, variable, raw] {
        let desks = [&here, &elsewhere].map(as_desk);
        for (here, elsewhere, call) in [
            (&here, &elsewhere, bash(command)),
            (&desks[0], &desks[1], ToolCall::PowerShell { command }),
        ] {
            let refused = rule(&check_tool(here, &call));
            assert_eq!(refused, Some(RuleId::ReleaseRaw), "{command}");
            let open = rule(&check_tool(elsewhere, &call));
            assert_eq!(open, None, "{command} in another project");
        }
    }
    for command in [
        "cd S:/Code/headwork/headwork; gh workflow run release.yml",
        "Set-Location S:/Code/headwork/headwork; gh workflow run release.yml",
    ] {
        assert_eq!(
            rule(&check_tool(
                &as_desk(&elsewhere),
                &ToolCall::PowerShell { command }
            )),
            Some(RuleId::ReleaseRaw),
            "{command}"
        );
    }
    assert_eq!(
        rule(&check_tool(
            &elsewhere,
            &bash("GH_REPO=Ivan091/headwork gh workflow run release.yml")
        )),
        Some(RuleId::ReleaseRaw),
        "the environment names headwork"
    );
}

#[test]
fn another_projects_release_workflow_is_its_own_business() {
    let raw = "gh workflow run release.yml";
    let elsewhere = Scope {
        other_projects: vec![GuardPath::new(WORKTREE)],
        enforced: RuleId::ALL.to_vec(),
        ..worker("sand")
    };
    assert_eq!(
        rule(&check_tool(&elsewhere, &bash(raw))),
        None,
        "its folder"
    );
    let moved = format!("cd S:/Code/headwork/headwork && {raw}");
    assert_eq!(
        rule(&check_tool(&elsewhere, &bash(&moved))),
        Some(RuleId::ReleaseRaw),
        "headwork's folder"
    );
    assert_eq!(
        rule(&check_tool(&desk_in(ME_SIM), &bash(raw))),
        None,
        "the desk in another project"
    );
    let unset = Scope {
        release_repo: None,
        ..desk()
    };
    assert_eq!(
        rule(&check_tool(&unset, &bash(raw))),
        None,
        "no released repository"
    );
}

#[test]
fn the_release_command_is_refused_with_a_hint_at_the_tool_and_its_dry_run_is_open() {
    let held = Scope {
        enforced: RuleId::ALL.to_vec(),
        ..worker("sand")
    };
    for (scope, expected) in [
        (held, RuleId::WorkerAdmin),
        (console(), RuleId::ConsoleAdmin),
        (desk(), RuleId::DeskAdmin),
    ] {
        for command in ["headwork release", "headwork.exe release --no-update"] {
            let decision = check_tool(&scope, &bash(command));
            assert_eq!(rule(&decision), Some(expected), "{command}");
            let text = decision
                .verdict()
                .map(|verdict| verdict.reason.as_str())
                .unwrap_or_default();
            assert!(text.contains("`release` tool"), "{text}");
        }
        for command in [
            "headwork release --dry-run",
            "headwork release --dry-run --json",
        ] {
            assert_eq!(rule(&check_tool(&scope, &bash(command))), None, "{command}");
        }
    }
}

#[test]
fn a_paid_eval_command_needs_the_users_allow() {
    let paid = [
        (
            "headwork eval baseline --release v2027.01.05.1",
            "headwork eval baseline",
        ),
        (
            "headwork eval run --tier live -k 3",
            "headwork eval run --tier live",
        ),
        (
            "headwork.exe eval run -k 3 --tier=live",
            "headwork eval run --tier live",
        ),
        (
            "cargo run -q -p headwork -- eval run --cases a --tier live",
            "headwork eval run --tier live",
        ),
    ];
    for (command, pattern) in paid {
        let scope = worker("sand");
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            Some(RuleId::UserOnly),
            "{command}"
        );
        let allowed = Scope {
            allowed_user_only: vec![pattern.to_owned()],
            ..worker("sand")
        };
        assert_eq!(
            rule(&check_tool(&allowed, &bash(command))),
            None,
            "{command}"
        );
        assert!(
            Reserved {
                patterns: &[pattern.to_owned()],
                except: &[],
            }
            .named_in(command)
                == [pattern],
            "an `Allow` ask naming `{command}` grants it"
        );
    }
    let other = Scope {
        allowed_user_only: vec!["headwork eval baseline".to_owned()],
        ..worker("sand")
    };
    assert_eq!(
        rule(&check_tool(&other, &bash("headwork eval run --tier live"))),
        Some(RuleId::UserOnly),
        "one allowance is not the other"
    );
    for command in [
        "headwork eval run",
        "headwork eval run --tier fake -k 3",
        "headwork eval run --help",
        "headwork eval support",
    ] {
        assert_eq!(
            rule(&check_tool(&worker("sand"), &bash(command))),
            None,
            "{command}"
        );
    }
}

#[test]
fn only_a_plain_push_reaches_the_default_branch() {
    let default = Some(RuleId::WorkerDefaultBranch);
    let repo = Some(RuleId::WorkerPushRepo);
    let force = Some(RuleId::WorkerForcePush);
    let table: &[(&str, &str, Option<RuleId>)] = &[
        ("git push origin master", "sand", None),
        ("git push origin master", "master", None),
        ("git push origin HEAD:master", "sand", None),
        ("git push -u origin HEAD", "master", None),
        ("git push", "master", None),
        ("git push -q origin sand master", "sand", None),
        (
            "for i in 1 2; do git push origin master && break; done",
            "sand",
            None,
        ),
        (
            "if git fetch; then git push origin HEAD:master; fi",
            "sand",
            None,
        ),
        ("git push --force origin master", "sand", default),
        ("git push -f", "master", default),
        ("git push origin +master", "sand", default),
        ("git push origin +HEAD:master", "sand", default),
        ("git push --force-with-lease origin master", "sand", default),
        ("git push origin :master", "sand", default),
        ("git push origin :refs/heads/master", "sand", default),
        ("git push --delete origin master", "sand", default),
        ("git push origin -d master", "sand", default),
        ("git push --all", "master", default),
        ("git push --all origin", "master", default),
        ("git push --tags", "master", default),
        ("git push --mirror", "master", default),
        ("git push --mirror", "sand", force),
        ("git push --prune origin master", "sand", default),
        ("git push --repo=fork", "master", default),
        ("git push fork master", "sand", repo),
        ("git push fork HEAD:master", "sand", repo),
        (
            "git push git@github.com:other/repo.git master",
            "sand",
            repo,
        ),
        ("git push unknown-remote master", "sand", default),
        ("git push S:/Code/other master", "sand", default),
        ("git push -o origin fork master", "sand", default),
        ("git push -qo origin fork master", "sand", default),
        ("git push --push-option origin fork master", "sand", default),
        ("git push --receive-pack=x origin master", "sand", default),
        ("git commit -m x", "master", default),
    ];
    for (command, branch, expected) in table {
        assert_eq!(
            rule(&check_tool(&worker(branch), &bash(command))),
            *expected,
            "{command} on {branch}"
        );
    }
}

#[test]
fn a_project_without_a_repository_list_pushes_its_default_branch_to_a_known_remote_only() {
    let default = Some(RuleId::WorkerDefaultBranch);
    let scope = Scope {
        allowed_repos: Vec::new(),
        remotes: Vec::new(),
        ..worker("sand")
    };
    let table: &[(&str, Option<RuleId>)] = &[
        ("git push origin master", None),
        ("git push git@github.com:other/repo.git master", None),
        ("git push unknown-remote sand", None),
        ("git push unknown-remote master", default),
        ("git push unknown-remote HEAD:master", default),
        ("git push S:/Code/other master", default),
        ("git push --force origin master", default),
        ("git push origin :master", default),
    ];
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command}"
        );
    }
}

#[test]
fn a_heavy_line_is_refused_not_rewritten_when_a_loop_in_it_runs_a_reserved_command() {
    let scope = Scope {
        enforced: enforced_by_mode(),
        ..worker("sand")
    };
    for (command, expected) in [
        ("headwork park", RuleId::WorkerAdmin),
        ("scripts/publish-now.sh x", RuleId::UserOnly),
    ] {
        let line = format!("cargo test && for i in 1; do {command}; done");
        assert_eq!(
            rule(&check_tool(&scope, &bash(&line))),
            Some(expected),
            "{line}"
        );
    }
}

#[test]
fn a_reserved_command_is_refused_behind_every_reserved_word_and_for_every_role() {
    let frames = [
        "for i in 1 2; do @; done",
        "for i in 1 2\ndo\n    @\ndone",
        "for i do @; done",
        "while true; do @; done",
        "until @; do sleep 1; done",
        "while ! @; do sleep 1; done",
        "if @; then echo ok; fi",
        "if true; then @; fi",
        "if true; then :; elif @; then :; fi",
        "if true; then :; else @; fi",
        "! @",
        "time ! @",
        "f() { @; }; f",
        "f() { if true; then @; fi; }; f",
        "case $1 in a) @;; esac",
        "case $1 in a|b) if true; then @; fi;; esac",
        "for i in 1; do timeout 5 @; done",
        "for i in 1; do bash -c '@'; done",
        "bash -c 'for i in 1; do @; done'",
        "for i in 1; do echo \"$i\" && @; done",
        "for i in 1; do cargo test; @; done",
        "for i in 1; do if true; then ! @; fi; done",
    ];
    let roles = [
        (worker("sand"), RuleId::WorkerAdmin),
        (console(), RuleId::ConsoleAdmin),
        (desk(), RuleId::DeskAdmin),
    ];
    for (scope, admin) in roles {
        let scope = Scope {
            enforced: enforced_by_mode(),
            ..scope
        };
        for frame in frames {
            for (command, expected) in [
                ("headwork park", admin),
                ("bash scripts/publish-now.sh x", RuleId::UserOnly),
            ] {
                let line = frame.replace('@', command);
                assert_eq!(
                    rule(&check_tool(&scope, &bash(&line))),
                    Some(expected),
                    "{:?}: {line}",
                    scope.role
                );
            }
        }
        if scope.role == Some(Role::Worker) {
            continue;
        }
        let command = "bash -c 'for i in 1; do headwork park; done'";
        assert_eq!(
            rule(&check_tool(&scope, &ToolCall::PowerShell { command })),
            Some(admin),
            "{:?} in PowerShell",
            scope.role
        );
    }
}

#[test]
fn other_commands_in_loops_and_reserved_words_as_arguments_keep_their_outcome() {
    let everywhere = [
        "for f in a b; do cat \"$f\"; done",
        "while read -r l; do echo \"$l\"; done < list.txt",
        "if git status; then git log --oneline -3; fi",
        "for i in 1 2; do headwork board; done",
        "for i in 1 2; do headwork park --help; done",
        "for x in headwork park; do echo \"$x\"; done",
        "for x in scripts/publish-now.sh; do cat \"$x\"; done",
        "for i in 1; do cat scripts/publish-now.sh; done",
        "echo do headwork park",
        "echo if then ! headwork park",
        "echo 'x; do headwork park'",
        "cat <<'EOF'\ndo headwork park\nEOF",
        "case headwork in park) echo x;; esac",
        "for i in 1; do git commit -m x; done",
        "for i in 1; do git push --force; done",
        "for i in 1; do gh pr merge 3; done",
    ];
    for scope in [worker("master"), console(), desk_in(ME_SIM)] {
        for command in everywhere {
            assert_eq!(
                rule(&check_tool(&scope, &bash(command))),
                None,
                "{:?}: {command}",
                scope.role
            );
        }
    }
    let own = "for i in 1 2; do headwork close me-sim-sand && break; done";
    assert_eq!(
        rule(&check_tool(&worker("sand"), &bash(own))),
        None,
        "a worker closes itself in a loop as outside"
    );
}

#[test]
fn an_allowed_reserved_command_runs_inside_a_loop_as_outside() {
    let scope = Scope {
        allowed_user_only: vec!["scripts/publish-now.sh".to_owned()],
        ..worker("sand")
    };
    for command in [
        "scripts/publish-now.sh x",
        "for i in 1 2; do scripts/publish-now.sh x; done",
        "if ! scripts/publish-now.sh x; then echo failed; fi",
    ] {
        assert_eq!(rule(&check_tool(&scope, &bash(command))), None, "{command}");
    }
    let typed = Scope {
        typed_prompt: true,
        ..desk()
    };
    let migrate = "for n in a b; do headwork migrate apply headwork/$n; done";
    assert_eq!(
        rule(&check_tool(&typed, &bash(migrate))),
        None,
        "on the user's typed word"
    );
    assert_eq!(
        rule(&check_tool(&desk(), &bash(migrate))),
        Some(RuleId::DeskAdmin),
        "without it"
    );
}

#[test]
fn a_merged_lead_is_told_which_part_is_still_open() {
    let part = headwork_core::wake::StalledPart {
        name: "demo-sand-review".to_owned(),
        why: headwork_core::wake::NoWake::Failed,
    };
    let cause = StuckCause::PartQuiet(part.clone());
    let facts = StopFacts {
        role: Role::Worker,
        task: Some(TaskState::Merged),
        blocked_in_row: 0,
        asked: false,
        ask_open: false,
        reported: false,
        reported_done: false,
        close_refusal: None,
        keep: false,
        review_part: false,
        cause: &cause,
        live_part: false,
        merge: MergeMode::Auto,
        background_live: false,
        stalled_part: Some(&part),
        reviewer_busy: false,
        waiting_on: None,
        merged_pr: true,
        wait_running: false,
        new_comments: None,
        unanswered_comments: 0,
        last_message: None,
    };
    let decision = check_stop(&facts);
    let (rule, reason) = decision
        .verdict()
        .map(|verdict| (verdict.rule, verdict.reason.clone()))
        .unzip();
    assert_eq!(rule, Some(RuleId::StopMergedNotDone), "{reason:?}");
    let reason = reason.unwrap_or_default();
    assert!(
        reason.contains("demo-sand-review will not wake you: it failed")
            && !reason.contains("nothing is left open"),
        "{reason}"
    );
}

/// The calls a session of this role may make of a command line: a worker has Bash alone.
fn shells<'a>(scope: &Scope, command: &'a str) -> Vec<ToolCall<'a>> {
    let mut calls = vec![bash(command)];
    if scope.role != Some(Role::Worker) {
        calls.push(ToolCall::PowerShell { command });
    }
    calls
}

fn as_desk(scope: &Scope) -> Scope {
    Scope {
        role: Some(Role::Desk),
        ..scope.clone()
    }
}

fn holds_reserved(scope: Scope) -> Scope {
    let words = |list: &[&str]| list.iter().map(|word| (*word).to_owned()).collect();
    Scope {
        user_only: words(&["pubtool publish", "scripts/send.sh", "cargo run -- publish"]),
        user_only_except: words(&[
            "pubtool publish list",
            "pubtool publish queue list",
            "cargo run -- publish list",
        ]),
        enforced: vec![RuleId::UserOnly],
        ..scope
    }
}

const RESERVED_RUN: &[&str] = &[
    "pubtool publish upload x",
    "pubtool publish",
    "pubtool.exe --db x publish upload y",
    "pubtool --db=x publish upload y",
    r"C:/tools/pubtool.exe -v --db x publish upload y",
    "scripts/send.sh x",
    "bash ./scripts/send.sh x",
    "S:/Code/a/scripts/send.sh x",
    "cd scripts && ./send.sh",
    "cd scripts && bash send.sh",
    "cd scripts; cd ../scripts; ./send.sh",
    "pushd scripts && ./send.sh",
    "echo \"$(echo \"`echo ')'`\"; pubtool publish upload x)\"",
    "cd scripts && at=\"$(cd .. && pwd)\" && ./send.sh",
    "if cd scripts; then ./send.sh; fi",
    "if true; then cd scripts; ./send.sh; fi",
    "cd scripts; for x in 1 2; do ./send.sh $x; done",
    "out=$(pubtool publish upload x)",
    "echo $(pubtool publish upload x)",
    "echo \"$(pubtool publish upload x)\"",
    "out=\"$(pubtool publish upload x 2>&1)\"",
    "echo \"a $(echo \"b $(pubtool publish upload x)\")\"",
    "echo \"`pubtool publish upload x`\"",
    "echo \"$(cat <<'EOF'\nit's (text\nEOF\npubtool publish upload x)\"",
    "bash -c 'pubtool publish upload x'",
    "bash -c 'echo \"$(pubtool publish upload x)\"'",
    "timeout 60 pubtool publish upload x",
    "if true; then pubtool publish upload x; fi",
    "for x in a b; do pubtool --db y publish upload $x; done",
    "true || pubtool publish upload x",
    "P=/c/pubtool.exe; $P publish upload x",
    "P=/c/pubtool.exe; \"$P\" publish upload x",
    "P=\"$HOME/bin/pubtool.exe\" && ${P} --db y publish upload x",
    "P=\"/c/Program Files/pubtool.exe\"; \"$P\" publish upload x",
    "P='pubtool --db y'; $P publish upload x",
    "export P=pubtool; $P publish upload x",
    "P=pubtool; Q=$P; $Q publish upload x",
    "P=pubtool; for x in a b; do $P publish upload $x; done",
    "if true; then P=pubtool; $P publish upload x; fi",
    "P=pubtool bash -c '$P publish upload x'",
    "P=scripts/send.sh; bash $P x",
    "cargo run --release -- publish upload x",
    "cargo run --release -p x -- publish upload x",
    "headwork gate run cpu -- pubtool publish upload x",
    "headwork gate run cpu -- bash -c 'pubtool publish upload x'",
    "headwork gate run cpu -- bash -c 'cd scripts && ./send.sh'",
    "headwork gate run cpu -- bash -c 'if true; then pubtool publish upload x; fi'",
    "P=pubtool; headwork gate run cpu -- $P publish upload x",
    "pubtool publish list && pubtool publish upload x",
    "pubtool publish upload x; pubtool publish upload x --dry-run",
    "pubtool publish upload x -- --dry-run",
    "pubtool --help publish upload x",
    "pubtool publish queue upload x",
];

const RESERVED_FREE: &[&str] = &[
    "pubtool publish list",
    "pubtool publish list --json",
    "pubtool publish --json list",
    "pubtool --db x publish --project y queue list",
    "cargo run --release -- publish list",
    "headwork gate run cpu -- pubtool publish list",
    "P=/c/pubtool.exe; $P publish list",
    "pubtool publish --help",
    "pubtool publish upload -h",
    "pubtool publish upload x --dry-run",
    "scripts/send.sh --dry-run x",
    "cd scripts && ./send.sh --help",
    "pubtool list",
    "pubtool list publish",
    "rg 'pubtool publish' docs",
    "rg \"pubtool publish\" docs",
    "echo pubtool publish upload x",
    "schtasks /create /tn x /tr 'pubtool publish upload x'",
    "git commit -m 'fix: pubtool publish upload retries'",
    "git commit -m \"fix: \\`pubtool publish\\` retries\"",
    "git commit -m \"$(cat <<'EOF'\nfix: don't run (pubtool publish\n\npubtool publish upload x\nEOF\n)\"",
    "cat scripts/send.sh",
    "cd scripts && cat send.sh",
    "cd other && ./send.sh",
    "(P=pubtool); $P publish upload x",
    "P=other; $P publish upload x",
    "P=pubtool; P=other; $P publish upload x",
    "echo \"$P publish\" pubtool publish",
    "echo '$(pubtool publish upload x)'",
];

#[test]
fn a_reserved_command_is_refused_in_every_form_a_line_runs_it() {
    for scope in [worker("sand"), console(), desk()].map(holds_reserved) {
        for command in RESERVED_RUN {
            assert_eq!(
                rule(&check_tool(&scope, &bash(command))),
                Some(RuleId::UserOnly),
                "{command} as {:?}",
                scope.role
            );
        }
    }
}

#[test]
fn a_read_only_form_or_a_mention_of_a_reserved_command_passes() {
    for scope in [worker("sand"), console(), desk()].map(holds_reserved) {
        for command in RESERVED_FREE {
            assert_ne!(
                rule(&check_tool(&scope, &bash(command))),
                Some(RuleId::UserOnly),
                "{command} as {:?}",
                scope.role
            );
        }
    }
}

#[test]
fn what_the_seatbelt_does_not_see_is_what_its_docs_say() {
    let scope = holds_reserved(worker("sand"));
    for command in [
        "eval 'pubtool publish upload x'",
        "echo x | xargs pubtool publish upload",
        "echo 'pubtool publish upload x' | bash",
        "$P publish upload x",
        "bash deploy.sh",
        "cat <<EOF\n$(pubtool publish upload x)\nEOF",
    ] {
        assert_eq!(rule(&check_tool(&scope, &bash(command))), None, "{command}");
    }
}

#[test]
fn an_allowed_reserved_command_runs_in_every_form_and_opens_no_other() {
    let scope = Scope {
        allowed_user_only: vec!["pubtool publish".to_owned()],
        ..holds_reserved(worker("sand"))
    };
    for command in [
        "pubtool --db x publish upload y",
        "P=pubtool; $P publish upload x",
    ] {
        assert_eq!(rule(&check_tool(&scope, &bash(command))), None, "{command}");
    }
    assert_eq!(
        rule(&check_tool(
            &scope,
            &bash("pubtool publish upload x && scripts/send.sh")
        )),
        Some(RuleId::UserOnly),
        "the other command"
    );
}

#[test]
fn the_desk_and_the_console_hold_powershell_to_the_reserved_commands() {
    for scope in [console(), desk()].map(holds_reserved) {
        for (command, expected) in [
            (r"C:\tools\pubtool.exe --db x publish upload y", true),
            ("Write-Output \"$(pubtool publish upload x)\"", true),
            ("cd scripts; .\\send.sh", true),
            ("Set-Location scripts; .\\send.sh", true),
            ("Push-Location -Path scripts; .\\send.sh", true),
            ("sl other; .\\send.sh", false),
            ("pubtool publish list", false),
            ("Write-Output 'pubtool publish upload x'", false),
        ] {
            assert_eq!(
                rule(&check_tool(&scope, &ToolCall::PowerShell { command }))
                    == Some(RuleId::UserOnly),
                expected,
                "{command} as {:?}",
                scope.role
            );
        }
    }
}

#[test]
fn the_wider_reading_of_reserved_commands_reaches_no_other_rule() {
    let scope = Scope {
        enforced: RuleId::ALL.to_vec(),
        ..holds_reserved(worker("sand"))
    };
    for command in [
        "headwork gate run cpu -- cargo test",
        "headwork gate run cpu -- bash -c 'cargo test && cargo clippy'",
        "echo \"$(cargo test)\"",
        "C=cargo; $C test",
    ] {
        assert_eq!(
            check_tool(&scope, &bash(command)),
            Decision::Allow,
            "{command}"
        );
    }
}

#[test]
fn a_worker_reviewer_or_explorer_is_refused_powershell_whole() {
    let base = Scope {
        enforced: enforced_by_mode(),
        ..worker("sand")
    };
    let reviewer = Scope {
        reviewer: true,
        ..base.clone()
    };
    let explorer = Scope {
        explorer: true,
        ..base.clone()
    };
    for scope in [base, reviewer, explorer] {
        for command in ["Get-ChildItem", "headwork board", "cargo test"] {
            let decision = check_tool(&scope, &ToolCall::PowerShell { command });
            assert_eq!(rule(&decision), Some(RuleId::WorkerPowershell), "{command}");
            assert!(
                decision.verdict().is_some_and(|verdict| verdict
                    .reason
                    .contains("powershell -NoProfile -Command")),
                "the hint names the way out"
            );
        }
    }
    assert_eq!(
        RuleId::WorkerPowershell.mode(),
        headwork_core::vocabulary::RuleMode::Enforce
    );
    assert_eq!(
        rule(&check_tool(
            &holds_reserved(worker("sand")),
            &bash("powershell -NoProfile -Command 'pubtool publish upload x'")
        )),
        Some(RuleId::UserOnly),
        "the way out is read"
    );
}

#[test]
fn a_release_of_headwork_is_never_written_by_hand() {
    let refused = Some(RuleId::ReleaseRaw);
    let table: &[(&str, Option<RuleId>)] = &[
        ("gh release create v1", refused),
        ("gh release new v1 a.zip", refused),
        (
            "gh release create v1 -t 'a title' -n notes -F notes.md --target master",
            refused,
        ),
        ("gh release upload v1 a.zip --clobber", refused),
        ("gh release edit v1 --draft=false", refused),
        ("gh release delete v1 -y", refused),
        ("gh release delete-asset v1 a.zip", refused),
        ("gh release -R Ivan091/headwork create v1", refused),
        ("gh release create v1 -dR Ivan091/headwork", refused),
        ("GH_REPO=Ivan091/headwork gh release create v1", refused),
        (
            "gh release create v1 --notes --repo=Ivan091/me-sim",
            refused,
        ),
        ("gh release list", None),
        ("gh release view v1 --json assets", None),
        ("gh release download v1 -p '*.zip'", None),
        ("gh release list create", None),
        ("gh release create v1 --repo Ivan091/me-sim", None),
        ("gh release new v1 --repo Ivan091/me-sim", None),
        ("gh release -R Ivan091/me-sim delete v1", None),
        ("gh release create v1 -dR Ivan091/me-sim -t 'x'", None),
        ("GH_REPO=Ivan091/me-sim gh release upload v1 a.zip", None),
    ];
    let held = Scope {
        enforced: RuleId::ALL.to_vec(),
        ..worker("sand")
    };
    for scope in [held.clone(), console(), desk()] {
        for (command, expected) in table {
            for call in shells(&scope, command) {
                if matches!(call, ToolCall::PowerShell { .. }) && command.starts_with("GH_REPO") {
                    continue;
                }
                assert_eq!(
                    rule(&check_tool(&scope, &call)),
                    *expected,
                    "{command} as {:?}",
                    scope.role
                );
            }
        }
    }
    let elsewhere = Scope {
        other_projects: vec![GuardPath::new(WORKTREE)],
        ..held
    };
    assert_eq!(
        rule(&check_tool(&elsewhere, &bash("gh release create v1"))),
        None,
        "in another project's folder"
    );
}

#[test]
fn a_commit_is_judged_by_the_branch_and_folder_the_line_leaves_it_in() {
    let refused = Some(RuleId::WorkerDefaultBranch);
    let temp_cd = format!("cd {TEMP}/x && git commit -m x");
    let temp_dash_c = format!("git -C {TEMP}/x commit -m x");
    let temp_subshell = format!("(cd {TEMP}/x) && git commit -m x");
    let table: &[(&str, &str, Option<RuleId>)] = &[
        ("git switch -c a-b && git commit -m x", "master", None),
        ("git checkout -b a-b && git commit -m x", "master", None),
        ("git checkout a-b && git commit -m x", "master", None),
        ("git switch a-b && git commit -m x", "master", None),
        ("git switch master && git commit -m x", "sand", refused),
        ("git switch main && git commit -m x", "sand", refused),
        ("git checkout master && git commit -m x", "sand", refused),
        (
            "git checkout Cargo.toml && git commit -m x",
            "master",
            refused,
        ),
        ("git checkout -- x && git commit -m x", "master", refused),
        (&temp_cd, "master", None),
        (&temp_dash_c, "master", None),
        (&temp_subshell, "master", refused),
    ];
    for (command, branch, expected) in table {
        assert_eq!(
            rule(&check_tool(&worker(branch), &bash(command))),
            *expected,
            "{command} on {branch}"
        );
    }
}

#[test]
fn a_line_switch_belongs_to_its_checkout_and_the_session_branch_to_its_own() {
    let refused = Some(RuleId::WorkerDefaultBranch);
    let table: &[(&str, &str, &str, Option<RuleId>)] = &[
        ("git -C @HELPER@ commit -m x", "master", "@OWN@", None),
        (
            "git -C @HELPER@ switch master && git -C @HELPER@ commit -m x",
            "sand",
            "@OWN@",
            refused,
        ),
        (
            "git -C @HELPER@ switch -c a-b && git commit -m x",
            "master",
            "@OWN@",
            refused,
        ),
        ("cd ../.. && git commit -m x", "master", "@SUB@", refused),
        ("git -C ../.. commit -m x", "master", "@SUB@", refused),
        ("cd @NESTED@ && git commit -m x", "master", "@OWN@", None),
        (
            "git -C @NESTED@ switch -c a && git commit -m x",
            "master",
            "@OWN@",
            refused,
        ),
        (
            "git switch -c a-b && (cd crates && cargo fmt) && git commit -m x",
            "master",
            "@OWN@",
            None,
        ),
        (
            "git switch master && (cd crates && ls) && git commit -m x",
            "sand",
            "@OWN@",
            refused,
        ),
    ];
    assert_in_checkouts(table);
}

#[test]
fn a_line_switch_is_read_as_git_reads_it() {
    let refused = Some(RuleId::WorkerDefaultBranch);
    let table: &[(&str, &str, &str, Option<RuleId>)] = &[
        (
            "git switch master && git pull --ff-only && git switch - && git commit -m x",
            "sand",
            "@OWN@",
            None,
        ),
        (
            "git switch -c tmp && git switch - && git commit -m x",
            "master",
            "@OWN@",
            refused,
        ),
        (
            "git switch -c tmp && git checkout @{-1} && git commit -m x",
            "master",
            "@OWN@",
            refused,
        ),
        (
            "git switch -c fix-x || git commit -m x",
            "master",
            "@OWN@",
            refused,
        ),
        (
            "git switch -c fix-x && git commit -m \"fix: a || b\"",
            "master",
            "@OWN@",
            None,
        ),
        (
            "git switch -c fix-x && git commit -m x || echo failed",
            "master",
            "@OWN@",
            None,
        ),
        (
            "git switch -c fix-x || { echo taken; git commit -m x; }",
            "master",
            "@OWN@",
            refused,
        ),
        (
            "git switch -c fix-x || true && git commit -m x",
            "master",
            "@OWN@",
            refused,
        ),
        (
            "git switch --detach && git commit -m x",
            "master",
            "@OWN@",
            None,
        ),
        (
            "git switch --create=a-b && git commit -m x",
            "master",
            "@OWN@",
            None,
        ),
        (
            "git switch --track origin/master && git commit -m x",
            "sand",
            "@OWN@",
            refused,
        ),
        (
            "git checkout -p a-b && git commit -m x",
            "master",
            "@OWN@",
            refused,
        ),
        (
            "git checkout docs/ && git commit -m x",
            "master",
            "@OWN@",
            refused,
        ),
    ];
    assert_in_checkouts(table);
}

/// Checks each line in a task folder `@OWN@` with a helper worktree `@HELPER@` and a worktree `@NESTED@` inside the task's.
fn assert_in_checkouts(table: &[(&str, &str, &str, Option<RuleId>)]) {
    let own = "S:/Code/demo-task";
    let helper = "S:/Code/demo-helper";
    let worktrees = "S:/Code/demo-task/.claude/worktrees";
    let filled = |text: &str| {
        text.replace("@OWN@", own)
            .replace("@SUB@", &format!("{own}/crates/core"))
            .replace("@HELPER@", helper)
            .replace("@NESTED@", &format!("{worktrees}/agent-1"))
    };
    for (command, branch, cwd, expected) in table {
        let mut scope = worker(branch);
        scope.cwd = filled(cwd);
        scope
            .writable
            .extend([own, helper, worktrees].map(GuardPath::new));
        assert_eq!(
            rule(&check_tool(&scope, &bash(&filled(command)))),
            *expected,
            "{command} on {branch} in {cwd}"
        );
    }
}

#[test]
fn a_temp_repository_is_free_even_when_the_session_stands_in_it() {
    let mut scope = worker("master");
    scope.cwd = format!("{TEMP}/probe");
    assert_eq!(rule(&check_tool(&scope, &bash("git commit -m x"))), None);
}

#[test]
fn a_push_after_a_switch_is_judged_by_the_new_branch() {
    let table: &[(&str, &str, Option<RuleId>)] = &[
        (
            "git switch master && git push --force",
            "sand",
            Some(RuleId::WorkerDefaultBranch),
        ),
        (
            "git switch master && git push --force-with-lease",
            "sand",
            Some(RuleId::WorkerDefaultBranch),
        ),
        (
            "git switch -c a-b && git push --force",
            "master",
            Some(RuleId::WorkerForcePush),
        ),
    ];
    for (command, branch, expected) in table {
        assert_eq!(
            rule(&check_tool(&worker(branch), &bash(command))),
            *expected,
            "{command} on {branch}"
        );
    }
}

#[test]
fn a_git_command_inside_a_substitution_is_judged() {
    let force = Some(RuleId::WorkerForcePush);
    let default = Some(RuleId::WorkerDefaultBranch);
    let table: &[(&str, &str, Option<RuleId>)] = &[
        ("echo $(git push -f origin sand)", "sand", force),
        ("echo \"$(git push -f origin sand)\"", "sand", force),
        ("x=`git push -f`", "sand", force),
        ("cat <(git push -f)", "sand", force),
        ("echo $(git commit -m x)", "master", default),
        (
            "X=\"$(cd S:/Code && pwd)\"; git commit -m x",
            "master",
            default,
        ),
        (
            "ROOT=\"$(cd S:/Code && pwd)\"; git push -f origin sand",
            "sand",
            force,
        ),
        (
            "git -C S:/Code/me-sim/me-sim push -f origin sand",
            "sand",
            force,
        ),
        (
            "cd S:/Code/me-sim/me-sim && git push -f origin sand",
            "sand",
            force,
        ),
    ];
    for (command, branch, expected) in table {
        let mut scope = worker(branch);
        scope.enforced = vec![RuleId::WorkerForcePush, RuleId::WorkerDefaultBranch];
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command} on {branch}"
        );
    }
}

#[test]
fn only_a_push_or_an_alias_can_hide_the_target_of_a_force() {
    let table: &[(&str, Option<RuleId>)] = &[
        ("git worktree remove --force \"$WT\"", None),
        ("git checkout --force $BRANCH", None),
        ("git add --force $f", None),
        (
            "git fetch origin \"+refs/heads/$b:refs/remotes/origin/$b\"",
            None,
        ),
        ("git $(echo push) --force", Some(RuleId::WorkerForcePush)),
        (
            "git push --force-with-lease origin refs/tags/v1",
            Some(RuleId::WorkerForcePush),
        ),
        (
            "git push --force-with-lease origin tag v1",
            Some(RuleId::WorkerForcePush),
        ),
    ];
    for (command, expected) in table {
        assert_eq!(
            rule(&check_tool(&worker("sand"), &bash(command))),
            *expected,
            "{command}"
        );
    }
}

#[test]
fn a_detached_head_takes_a_lease_push_only_after_the_line_names_a_branch() {
    let force = Some(RuleId::WorkerForcePush);
    let default = Some(RuleId::WorkerDefaultBranch);
    let other = format!("{TEMP}/other");
    let table: &[(String, Option<&str>, Option<RuleId>)] = &[
        (
            "git switch sand && git push --force-with-lease".to_owned(),
            None,
            None,
        ),
        (
            "git checkout sand && git push --force-with-lease origin HEAD".to_owned(),
            None,
            None,
        ),
        (
            "git rebase --abort && git push --force-with-lease".to_owned(),
            None,
            force,
        ),
        (
            "git rebase origin/master && git push --force-with-lease".to_owned(),
            None,
            force,
        ),
        (
            "git rebase --continue && git switch --detach && git push --force-with-lease"
                .to_owned(),
            None,
            force,
        ),
        (
            "git rebase --continue && git push --force-with-lease".to_owned(),
            Some("master"),
            default,
        ),
        (
            "git rebase --continue && git push --force-with-lease origin HEAD".to_owned(),
            Some("sand"),
            None,
        ),
        (
            format!("git -C {other} rebase --continue && git push --force-with-lease"),
            None,
            force,
        ),
        (
            format!("git -C {other} rebase --continue && git -C {other} push --force-with-lease"),
            Some("sand"),
            force,
        ),
        (
            format!("git -C {other} switch b && git -C {other} push --force-with-lease"),
            None,
            None,
        ),
        (
            format!("git -C {other} push --force-with-lease origin HEAD"),
            None,
            force,
        ),
        (
            format!("git -C {other} push --force-with-lease origin b"),
            None,
            None,
        ),
        (
            "git rebase --continue && git push --force-with-lease".to_owned(),
            None,
            force,
        ),
    ];
    for (command, rebasing, expected) in table {
        let mut scope = worker("HEAD");
        scope.rebasing = rebasing.map(str::to_owned);
        assert_eq!(
            rule(&check_tool(&scope, &bash(command))),
            *expected,
            "{command} rebasing {rebasing:?}"
        );
    }
}
