//! The admission guard under a dispatch pause: top-level work is refused, parts of live work and overrides pass, and the
//! machine mode keeps its own refusal first.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::{
    AdmissionRefusal, CloseMode, Config, DispatchGate, MachineMode, MergeMode, ProjectName, Slug,
    TaskRequest, admit,
};

fn config() -> Config {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap()
}

fn request() -> TaskRequest {
    TaskRequest {
        project: ProjectName::new("me-sim").unwrap(),
        slug: Slug::new("scene-one").unwrap(),
        kind: "scene".to_owned(),
        model: None,
        effort: None,
        in_main: false,
        keep: false,
        close: CloseMode::Confirm,
        review: None,
        decision: None,
        merge: MergeMode::Ask,
    }
}

#[test]
fn a_pause_refuses_top_level_work_only() {
    let config = config();
    let ask = |dispatch| {
        admit(
            &config,
            &request(),
            false,
            MachineMode::Normal,
            dispatch,
            &[],
        )
    };
    assert_eq!(
        ask(DispatchGate::Paused).unwrap_err(),
        AdmissionRefusal::DispatchPaused,
        "top-level"
    );
    for gate in [
        DispatchGate::Open,
        DispatchGate::PausedButPart,
        DispatchGate::Overridden,
    ] {
        assert!(ask(gate).is_ok(), "{gate:?}");
    }
}

#[test]
fn the_machine_mode_is_refused_before_the_pause() {
    let config = config();
    for machine in [
        MachineMode::Parking,
        MachineMode::Parked,
        MachineMode::Resuming,
    ] {
        assert_eq!(
            admit(
                &config,
                &request(),
                false,
                machine,
                DispatchGate::Paused,
                &[]
            )
            .unwrap_err(),
            AdmissionRefusal::MachineMode(machine),
            "{machine:?}"
        );
    }
}

#[test]
fn the_pause_is_refused_before_a_taken_name() {
    let config = config();
    assert_eq!(
        admit(
            &config,
            &request(),
            true,
            MachineMode::Normal,
            DispatchGate::Paused,
            &[]
        )
        .unwrap_err(),
        AdmissionRefusal::DispatchPaused
    );
}

#[test]
fn a_standing_session_past_the_cap_is_refused_and_zero_sets_no_cap() {
    let mut config = config();
    let held: Vec<String> = ["me-sim-a", "me-sim-b", "me-sim-c"]
        .map(str::to_owned)
        .to_vec();
    let ask = |config: &Config, keep, standing: &[String]| {
        let request = TaskRequest { keep, ..request() };
        admit(
            config,
            &request,
            false,
            MachineMode::Normal,
            DispatchGate::Open,
            standing,
        )
    };
    assert_eq!(config.standing.max, 3, "the default");
    assert!(ask(&config, true, &held[..2]).is_ok(), "room");
    let refusal = ask(&config, true, &held).unwrap_err();
    assert_eq!(
        refusal,
        AdmissionRefusal::StandingCap {
            max: 3,
            holders: held.clone(),
        }
    );
    let message = refusal.to_string();
    assert!(message.contains("`[standing] max` = 3"), "{message}");
    assert!(
        message.contains("me-sim-a, me-sim-b, me-sim-c"),
        "{message}"
    );
    assert!(ask(&config, false, &held).is_ok(), "not a standing session");
    config.standing.max = 0;
    assert!(ask(&config, true, &held).is_ok(), "no cap");
}
