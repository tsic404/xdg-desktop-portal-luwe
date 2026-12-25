#![allow(unused)]

use serde_json::json;

use crate::backend::{Interface, RequestGate};
use crate::protocol::{Counter, EffectKind, PromptKind, Reason};
use crate::test_support::{
    expect_closed, expect_code, ok_results, result_text, FakeEnv, FakePromptDecision,
};
use crate::world::{SourceList, SourceWindow};

fn screenshot_call(env: &FakeEnv, options: serde_json::Value) -> crate::backend::StandardCall {
    env.new_call(
        Interface::Screenshot,
        "Screenshot",
        "/org/freedesktop/portal/desktop/request/1_500/shot",
        None,
        Some("wayland:1"),
        options,
    )
}

#[tokio::test]
async fn one_confirmed_screenshot_delivers_one_uri_and_creates_no_ongoing_effect() {
    let env = FakeEnv::new();
    let call = screenshot_call(&env, json!({}));
    let outcome = env.backend.handle_standard(call, RequestGate::new()).await;
    let results = ok_results(outcome);
    assert_eq!(result_text(&results, "uri"), "file:///fake/still-1.png");
    {
        let state = env.state.lock().unwrap();
        assert_eq!(state.open_prompt_calls.len(), 1);
        assert_eq!(state.open_prompt_calls[0].1, PromptKind::Screenshot);
        for choice in &state.open_prompt_calls[0].3 {
            assert!(choice.window.is_some());
            assert!(choice.device.is_none());
        }
        assert_eq!(state.capture_starts.len(), 1);
        assert_eq!(state.capture_starts[0].request.kind, EffectKind::Still);
        assert_eq!(state.capture_starts[0].request.windows.len(), 1);
        assert_eq!(state.still_calls.len(), 1);
        assert_eq!(state.capture_stop_calls.len(), 1);
        assert!(state.media_prepares.is_empty());
        assert!(state.media_enables.is_empty());
        assert!(state.prepare_input_calls.is_empty());
    }
    let backend_state = env.backend.state.lock().await;
    assert!(backend_state.sessions.is_empty());
    assert!(backend_state.shares.rows.is_empty());
}

#[tokio::test]
async fn non_window_screenshot_targets_are_refused_without_a_prompt() {
    let env = FakeEnv::new();
    for target in [1u64, 4, 8, 3] {
        let call = screenshot_call(&env, json!({"target": target}));
        let outcome = env.backend.handle_standard(call, RequestGate::new()).await;
        expect_code(outcome, 2);
    }
    let call = screenshot_call(&env, json!({"target": "2"}));
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn source_read_failure_is_rejected_but_an_empty_source_set_can_be_cancelled() {
    let env = FakeEnv::new();
    env.state.lock().unwrap().sources_error = Some(Reason::NotAvailable);
    let call = screenshot_call(&env, json!({}));
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());

    let env = FakeEnv::new();
    env.state.lock().unwrap().sources.clear();
    env.state.lock().unwrap().prompt_behavior.decision = FakePromptDecision::Cancel;
    let call = screenshot_call(&env, json!({}));
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        1,
    );
    assert!(env.state.lock().unwrap().open_prompt_calls[0].3.is_empty());
    assert!(env.state.lock().unwrap().capture_starts.is_empty());
}

#[tokio::test]
async fn wrong_parent_and_unverified_origin_never_prompt() {
    let env = FakeEnv::new();
    env.state.lock().unwrap().parent_results.push_back(Ok(None));
    let call = screenshot_call(&env, json!({}));
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());

    let env = FakeEnv::new();
    let call = screenshot_call(&env, json!({}));
    let serial = call.dispatch_serial;
    env.with_origin(serial, |origin| {
        origin.error = Some(Reason::Unauthenticated)
    });
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn a_window_removed_before_confirmation_prevents_capture() {
    let env = FakeEnv::new();
    let window = env.state.lock().unwrap().sources[0].clone();
    {
        let mut state = env.state.lock().unwrap();
        state.sources_results.push_back(Ok(SourceList {
            revision: Counter::new(1),
            windows: vec![window.clone()],
        }));
        state.sources_results.push_back(Ok(SourceList {
            revision: Counter::new(2),
            windows: Vec::new(),
        }));
    }
    let call = screenshot_call(&env, json!({}));
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().capture_starts.is_empty());
    assert!(env.state.lock().unwrap().still_calls.is_empty());
}

#[tokio::test]
async fn repointed_or_expired_consent_never_captures() {
    let env = FakeEnv::new();
    env.state.lock().unwrap().prompt_behavior.echo = crate::test_support::FakeEcho::Repoint;
    let call = screenshot_call(&env, json!({}));
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().capture_starts.is_empty());

    let env = FakeEnv::new();
    env.state
        .lock()
        .unwrap()
        .prompt_behavior
        .consent_expires_delta = -1;
    let call = screenshot_call(&env, json!({}));
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().capture_starts.is_empty());
}

#[tokio::test]
async fn closing_the_request_while_prompting_cancels_without_capture() {
    let env = FakeEnv::new();
    env.state.lock().unwrap().prompt_behavior.decision = FakePromptDecision::Never;
    let call = screenshot_call(&env, json!({}));
    let handle = call.handle.clone();
    let backend = env.backend.clone();
    let gate = RequestGate::new();
    env.backend.register_request(&handle, gate.clone()).await;
    let task = tokio::spawn(async move { backend.handle_standard(call, gate).await });
    for _ in 0..100 {
        if !env.state.lock().unwrap().open_prompt_calls.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    env.backend.close_request(&handle).await;
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), task)
        .await
        .expect("exits")
        .expect("join");
    expect_closed(outcome);
    let state = env.state.lock().unwrap();
    assert!(!state.cancel_prompt_calls.is_empty());
    assert!(state.capture_starts.is_empty());
    assert!(state.still_calls.is_empty());
}

#[tokio::test]
async fn still_storage_failure_and_pick_color_do_not_deliver() {
    let env = FakeEnv::new();
    env.state.lock().unwrap().still_error = Some(Reason::NotAuthorized);
    let call = screenshot_call(&env, json!({}));
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert_eq!(env.state.lock().unwrap().capture_stop_calls.len(), 1);

    let call = env.new_call(
        Interface::Screenshot,
        "PickColor",
        "/org/freedesktop/portal/desktop/request/1_500/color",
        None,
        Some("wayland:1"),
        json!({}),
    );
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
}

#[tokio::test]
async fn prompt_invalidated_reason_is_failed_not_cancelled() {
    let env = FakeEnv::new();
    env.state.lock().unwrap().prompt_behavior.decision =
        FakePromptDecision::Invalidate(Reason::NotAuthorized);
    let call = screenshot_call(&env, json!({}));
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().capture_starts.is_empty());
}
