use super::*;
use rein_core::step::Answers;

/// A timeout step, as the clock makes it: an error whose reason is `timeout`.
fn timeout_step() -> StepResponse {
    StepResponse::Error {
        version: PROTOCOL_VERSION,
        message: "run r passed its 1s limit (2s)".into(),
        key: Some("main.ready".into()),
        diagnostics: Vec::new(),
        answers: Answers::new(),
        trace: Vec::new(),
        reason: Some("timeout".into()),
        budget: Some("run".into()),
        limit_s: Some(1),
        elapsed_s: Some(2),
    }
}

#[test]
fn a_timeout_error_exits_124() {
    assert_eq!(exit_code(&timeout_step()), TIMEOUT);
    assert_eq!(step_exit_code(&timeout_step()), TIMEOUT);
}

#[test]
fn a_plain_error_does_not_exit_124() {
    let plain = invalid_request("bad answer");
    assert_eq!(exit_code(&plain), FAILED);
    assert_eq!(step_exit_code(&plain), FAILED);
}
