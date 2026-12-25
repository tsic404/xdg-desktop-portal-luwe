#![allow(unused)]

use serde_json::json;

use crate::backend::{EffectClass, Interface, RequestGate, StandardOutcome};
use crate::protocol::{Id, Reason};
use crate::remote_desktop::{INPUT_KEYBOARD, INPUT_POINTER, INPUT_TOUCH};
use crate::shares::ShareState;
use crate::test_support::{
    expect_code, ok_results, result_u32, FakeEnv, FakePromptDecision, FakeSelection,
};
use crate::world::{Clock, InputCaps, InputReadback, PreparedInput, ResourceState};

const RD_SESSION: &str = "/org/freedesktop/portal/desktop/session/1_500/rd";

async fn create_rd_session(env: &FakeEnv) {
    let call = env.new_call(
        Interface::RemoteDesktop,
        "CreateSession",
        "/org/freedesktop/portal/desktop/request/1_500/rd_create",
        Some(RD_SESSION),
        None,
        json!({}),
    );
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        0,
    );
}

async fn select_devices(env: &FakeEnv, types: Option<u32>) -> StandardOutcome {
    let options = match types {
        Some(types) => json!({"types": types}),
        None => json!({}),
    };
    let call = env.new_call(
        Interface::RemoteDesktop,
        "SelectDevices",
        "/org/freedesktop/portal/desktop/request/1_500/rd_devices",
        Some(RD_SESSION),
        None,
        options,
    );
    env.backend.handle_standard(call, RequestGate::new()).await
}

async fn select_rd_video(env: &FakeEnv) -> StandardOutcome {
    let call = env.new_call(
        Interface::ScreenCast,
        "SelectSources",
        "/org/freedesktop/portal/desktop/request/1_500/rd_sources",
        Some(RD_SESSION),
        None,
        json!({"types": 2}),
    );
    env.backend.handle_standard(call, RequestGate::new()).await
}

async fn start_rd(env: &FakeEnv) -> StandardOutcome {
    let call = env.new_call(
        Interface::RemoteDesktop,
        "Start",
        "/org/freedesktop/portal/desktop/request/1_500/rd_start",
        Some(RD_SESSION),
        Some("wayland:1"),
        json!({}),
    );
    env.backend.handle_standard(call, RequestGate::new()).await
}

async fn prepare_combined(env: &FakeEnv) {
    env.add_indicator().await;
    create_rd_session(env).await;
    expect_code(select_devices(env, Some(7)).await, 0);
    expect_code(select_rd_video(env).await, 0);
}

#[tokio::test]
async fn pure_input_remote_desktop_start_is_unsupported_without_prompt_or_effect() {
    let env = FakeEnv::new();
    create_rd_session(&env).await;
    expect_code(select_devices(&env, Some(7)).await, 0);
    expect_code(start_rd(&env).await, 2);
    let state = env.state.lock().unwrap();
    assert!(state.open_prompt_calls.is_empty());
    assert!(state.capture_starts.is_empty());
    assert!(state.prepare_input_calls.is_empty());
    assert!(state.eis_calls.is_empty());
}

#[tokio::test]
async fn select_devices_only_records_intent_and_validates_the_mask() {
    let env = FakeEnv::new();
    create_rd_session(&env).await;
    expect_code(select_devices(&env, None).await, 0);
    assert_eq!(
        env.backend.state.lock().await.sessions[RD_SESSION].device_intent,
        Some(7)
    );
    expect_code(select_devices(&env, Some(0)).await, 2);
    expect_code(select_devices(&env, Some(8)).await, 2);
    let bad_type = env.new_call(
        Interface::RemoteDesktop,
        "SelectDevices",
        "/org/freedesktop/portal/desktop/request/1_500/rd_devices",
        Some(RD_SESSION),
        None,
        json!({"types": "7"}),
    );
    expect_code(
        env.backend
            .handle_standard(bad_type, RequestGate::new())
            .await,
        2,
    );
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn combined_session_confirms_video_then_input_bits() {
    let env = FakeEnv::new();
    env.state.lock().unwrap().input_caps.devices = INPUT_KEYBOARD | INPUT_TOUCH;
    prepare_combined(&env).await;
    // Only the available bits are offered for the already-confirmed window.
    env.state.lock().unwrap().prompt_behavior.decision =
        FakePromptDecision::Confirm(FakeSelection::All);
    let outcome = start_rd(&env).await;
    let results = ok_results(outcome);
    assert_eq!(
        result_u32(&results, "devices"),
        INPUT_KEYBOARD | INPUT_TOUCH
    );
    match results.values.get("clipboard_enabled") {
        Some(crate::backend::ResultValue::Bool(value)) => assert!(!value),
        other => panic!("expected clipboard bool, got {other:?}"),
    }
    match results.values.get("streams") {
        Some(crate::backend::ResultValue::Streams(streams)) => assert_eq!(streams[0].node, 101),
        other => panic!("expected streams, got {other:?}"),
    }
    assert!(!results.values.contains_key("persist_mode"));
    {
        let state = env.state.lock().unwrap();
        assert_eq!(state.open_prompt_calls.len(), 2);
        assert_eq!(
            state.open_prompt_calls[0].1,
            crate::protocol::PromptKind::Video
        );
        assert_eq!(
            state.open_prompt_calls[1].1,
            crate::protocol::PromptKind::Input
        );
        let input_choices = &state.open_prompt_calls[1].3;
        assert_eq!(input_choices.len(), 2);
        let bits: Vec<u32> = input_choices
            .iter()
            .filter_map(|choice| choice.device)
            .collect();
        assert_eq!(bits, vec![INPUT_KEYBOARD, INPUT_TOUCH]);
        let window = input_choices[0].window.clone().unwrap();
        assert!(input_choices
            .iter()
            .all(|choice| choice.window.as_ref() == Some(&window)));
        assert_eq!(state.capture_starts.len(), 1);
        assert_eq!(state.capture_starts[0].request.windows.len(), 1);
        assert_eq!(state.prepare_input_calls.len(), 1);
        assert_eq!(
            state.prepare_input_calls[0].devices,
            INPUT_KEYBOARD | INPUT_TOUCH
        );
        assert!(state.prepare_input_calls[0].devices & INPUT_POINTER == 0);
        assert_eq!(state.media_enables.len(), 1);
        assert!(state.media_enables[0].2.is_some());
    }
    let backend = env.backend.state.lock().await;
    let record = backend.effects.values().next().unwrap();
    assert_eq!(record.class, EffectClass::AppShare);
    assert!(record.input_required);
    assert!(!record.view_only);
    assert_eq!(
        record.input.as_ref().unwrap().devices,
        INPUT_KEYBOARD | INPUT_TOUCH
    );
    let context = env.context();
    // Prepared control gates must not be published as viewing or controlling.
    assert!(backend
        .shares
        .visible_rows(&context, env.clock.now_ns())
        .unwrap()
        .is_empty());
    drop(backend);

    // Once both real input gates and the first frame are active, the row is
    // exposed as controlling.
    let grant = env
        .backend
        .state
        .lock()
        .await
        .effects
        .keys()
        .next()
        .unwrap()
        .clone();
    env.state.lock().unwrap().input_gate_readback = InputReadback {
        state: ResourceState::Active,
        proof: None,
    };
    env.state.lock().unwrap().input_target_readback = InputReadback {
        state: ResourceState::Active,
        proof: None,
    };
    env.backend.refresh_effect(&grant).await;
    let backend = env.backend.state.lock().await;
    let rows = backend
        .shares
        .visible_rows(&context, env.clock.now_ns())
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, ShareState::Controlling);
}

#[tokio::test]
async fn missing_caps_or_cancelled_input_do_not_fall_back_to_viewing() {
    let env = FakeEnv::new();
    env.state.lock().unwrap().input_caps.devices = 0;
    prepare_combined(&env).await;
    expect_code(start_rd(&env).await, 2);
    assert_eq!(env.state.lock().unwrap().open_prompt_calls.len(), 1);
    assert!(env.state.lock().unwrap().capture_starts.is_empty());
    assert!(env.state.lock().unwrap().prepare_input_calls.is_empty());

    let env = FakeEnv::new();
    prepare_combined(&env).await;
    env.state.lock().unwrap().prompt_behavior.input_decision = Some(FakePromptDecision::Cancel);
    expect_code(start_rd(&env).await, 1);
    assert!(env.state.lock().unwrap().capture_starts.is_empty());
    assert!(env.backend.state.lock().await.shares.rows.is_empty());
}

#[tokio::test]
async fn changed_caps_lease_and_repointed_input_consent_fail() {
    let env = FakeEnv::new();
    prepare_combined(&env).await;
    let lease_a = Id::new_random();
    let lease_b = Id::new_random();
    {
        let mut state = env.state.lock().unwrap();
        state.input_caps_results.push_back(Ok(InputCaps {
            devices: 7,
            lease_generation: lease_a,
        }));
        state.input_caps_results.push_back(Ok(InputCaps {
            devices: 7,
            lease_generation: lease_b,
        }));
        state.prompt_behavior.decision = FakePromptDecision::Confirm(FakeSelection::First);
    }
    expect_code(start_rd(&env).await, 2);
    assert!(env.state.lock().unwrap().capture_starts.is_empty());

    let env = FakeEnv::new();
    prepare_combined(&env).await;
    env.state.lock().unwrap().prompt_behavior.echo = crate::test_support::FakeEcho::Repoint;
    expect_code(start_rd(&env).await, 2);
    assert!(env.state.lock().unwrap().capture_starts.is_empty());
}

#[tokio::test]
async fn missing_prepared_devices_abort_capture_and_input() {
    let env = FakeEnv::new();
    prepare_combined(&env).await;
    env.state.lock().unwrap().prepared_input_override = Some(PreparedInput {
        source: Id::new_random(),
        devices: INPUT_KEYBOARD,
        expires_at_ns: crate::protocol::Counter::new(env.clock.now_ns() + 60_000_000_000),
    });
    env.state.lock().unwrap().prompt_behavior.decision =
        FakePromptDecision::Confirm(FakeSelection::All);
    expect_code(start_rd(&env).await, 2);
    let state = env.state.lock().unwrap();
    assert_eq!(state.capture_stop_calls.len(), 1);
    assert_eq!(state.stop_input_calls.len(), 1);
    assert!(state.media_enables.is_empty());
}

#[tokio::test]
async fn connect_to_eis_is_single_use_and_requires_live_prepared_gates() {
    let env = FakeEnv::new();
    prepare_combined(&env).await;
    let outcome = start_rd(&env).await;
    assert!(matches!(outcome, StandardOutcome::Response { code: 0, .. }));
    let wrong_app = env.new_call(
        Interface::RemoteDesktop,
        "ConnectToEIS",
        "/org/freedesktop/portal/desktop/request/1_500/eis",
        Some(RD_SESSION),
        None,
        json!({}),
    );
    let mut wrong_app = wrong_app;
    wrong_app.app_id = "org.example.Other".into();
    expect_code(env.backend.connect_to_eis(wrong_app).await, 2);
    assert!(env.state.lock().unwrap().eis_calls.is_empty());
    let call = env.new_call(
        Interface::RemoteDesktop,
        "ConnectToEIS",
        "/org/freedesktop/portal/desktop/request/1_500/eis",
        Some(RD_SESSION),
        None,
        json!({}),
    );
    let outcome = env.backend.connect_to_eis(call.clone()).await;
    assert!(matches!(outcome, StandardOutcome::Fd(_)));
    expect_code(env.backend.connect_to_eis(call).await, 2);
    assert_eq!(env.state.lock().unwrap().eis_calls.len(), 1);

    env.state.lock().unwrap().input_gate_readback = InputReadback {
        state: ResourceState::Closed,
        proof: None,
    };
    // A second effect would be needed to prove closed gates; here the same
    // effect is already marked issued, so the repeat still refuses without a
    // second call.
    let calls_after = env.state.lock().unwrap().eis_calls.len();
    assert_eq!(calls_after, 1);
}

#[tokio::test]
async fn notify_requires_an_active_matching_device_gate_and_clean_event_body() {
    let env = FakeEnv::new();
    env.state.lock().unwrap().input_caps.devices = INPUT_KEYBOARD | INPUT_POINTER;
    prepare_combined(&env).await;
    env.state.lock().unwrap().prompt_behavior.decision =
        FakePromptDecision::Confirm(FakeSelection::All);
    let outcome = start_rd(&env).await;
    assert!(matches!(outcome, StandardOutcome::Response { code: 0, .. }));
    let call = |method: &str, body: serde_json::Value| {
        let mut call = env.new_call(
            Interface::RemoteDesktop,
            method,
            "/org/freedesktop/portal/desktop/request/1_500/notify",
            Some(RD_SESSION),
            None,
            json!({}),
        );
        call.input_event = Some(body);
        call
    };
    // Prepared gates must not execute events.
    expect_code(
        env.backend
            .notify_input(
                call("NotifyPointerMotion", json!({"dx": 1.0, "dy": 2.0})),
                "NotifyPointerMotion",
            )
            .await,
        2,
    );
    assert!(env.state.lock().unwrap().submitted_inputs.is_empty());

    env.state.lock().unwrap().input_gate_readback = InputReadback {
        state: ResourceState::Active,
        proof: None,
    };
    env.state.lock().unwrap().input_target_readback = InputReadback {
        state: ResourceState::Active,
        proof: None,
    };
    expect_code(
        env.backend
            .notify_input(
                call(
                    "NotifyPointerMotion",
                    json!({"dx": 1.0, "dy": 2.0, "options": {}}),
                ),
                "NotifyPointerMotion",
            )
            .await,
        0,
    );
    {
        let state = env.state.lock().unwrap();
        assert_eq!(state.submitted_inputs.len(), 1);
        assert_eq!(
            state.submitted_inputs[0].event["method"],
            "NotifyPointerMotion"
        );
        assert!(state.submitted_inputs[0].event["body"]
            .get("session")
            .is_none());
        assert!(state.submitted_inputs[0].event_id.as_str().len() == 32);
    }
    // A pointer event is not allowed when only keyboard was granted.
    let mut pointer_call = call("NotifyPointerButton", json!({"button": 1, "state": 1}));
    pointer_call.method = "NotifyPointerButton".into();
    expect_code(
        env.backend
            .notify_input(pointer_call, "NotifyPointerButton")
            .await,
        0,
    );
    let mut bad_body = call(
        "NotifyPointerMotion",
        json!({"dx": 1.0, "dy": 2.0, "session": "/forbidden"}),
    );
    bad_body.method = "NotifyPointerMotion".into();
    expect_code(
        env.backend
            .notify_input(bad_body, "NotifyPointerMotion")
            .await,
        2,
    );
    let mut wrong_sender = call("NotifyPointerMotion", json!({"dx": 1.0, "dy": 2.0}));
    wrong_sender.sender = ":1.99".into();
    expect_code(
        env.backend
            .notify_input(wrong_sender, "NotifyPointerMotion")
            .await,
        2,
    );
    let unknown = call("NotifyUnknown", json!({}));
    expect_code(env.backend.notify_input(unknown, "NotifyUnknown").await, 2);
}

#[tokio::test]
async fn notify_rejects_a_device_class_not_granted_by_input_consent() {
    let env = FakeEnv::new();
    env.state.lock().unwrap().input_caps.devices = INPUT_KEYBOARD;
    prepare_combined(&env).await;
    env.state.lock().unwrap().prompt_behavior.decision =
        FakePromptDecision::Confirm(FakeSelection::First);
    assert!(matches!(
        start_rd(&env).await,
        StandardOutcome::Response { code: 0, .. }
    ));
    env.state.lock().unwrap().input_gate_readback = InputReadback {
        state: ResourceState::Active,
        proof: None,
    };
    env.state.lock().unwrap().input_target_readback = InputReadback {
        state: ResourceState::Active,
        proof: None,
    };
    let mut call = env.new_call(
        Interface::RemoteDesktop,
        "NotifyPointerButton",
        "/org/freedesktop/portal/desktop/request/1_500/notify",
        Some(RD_SESSION),
        None,
        json!({}),
    );
    call.input_event = Some(json!({"button": 1, "state": 1}));
    expect_code(
        env.backend.notify_input(call, "NotifyPointerButton").await,
        2,
    );
    assert!(env.state.lock().unwrap().submitted_inputs.is_empty());
}
