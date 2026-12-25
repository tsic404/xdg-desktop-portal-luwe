#![allow(unused)]

use serde_json::json;

use crate::backend::{
    DeliveryResult, EffectClass, Interface, Lifecycle, RequestGate, StandardOutcome,
};
use crate::private::{PeerLink, PrivateEndpointKind, PrivateHandler};
use crate::protocol::{
    CaptureRef, CloseKind, CloseProof, Counter, EffectKey, Id, PortalError, Reason,
};
use crate::shares::ShareState;
use crate::test_support::{
    close_proof, expect_code, ok_results, result_u32, window_b, FakeEnv, FakePromptDecision,
    FakeSelection,
};
use crate::world::{
    CaptureReadback, Clock, PanelState, RecordingArm, RecordingFacts, RemoteConnection,
    ResourceState, StreamNode, VideoReadback,
};

const SC_SESSION: &str = "/org/freedesktop/portal/desktop/session/1_500/sc";

async fn create_session(env: &FakeEnv) {
    let call = env.new_call(
        Interface::ScreenCast,
        "CreateSession",
        "/org/freedesktop/portal/desktop/request/1_500/create",
        Some(SC_SESSION),
        None,
        json!({}),
    );
    let outcome = env.backend.handle_standard(call, RequestGate::new()).await;
    expect_code(outcome, 0);
}

async fn select_sources(env: &FakeEnv, options: serde_json::Value) -> StandardOutcome {
    let call = env.new_call(
        Interface::ScreenCast,
        "SelectSources",
        "/org/freedesktop/portal/desktop/request/1_500/select",
        Some(SC_SESSION),
        None,
        options,
    );
    env.backend.handle_standard(call, RequestGate::new()).await
}

async fn start_screencast(env: &FakeEnv) -> StandardOutcome {
    let call = env.new_call(
        Interface::ScreenCast,
        "Start",
        "/org/freedesktop/portal/desktop/request/1_500/start",
        Some(SC_SESSION),
        Some("wayland:1"),
        json!({}),
    );
    env.backend.handle_standard(call, RequestGate::new()).await
}

async fn prepare_app_share(env: &FakeEnv) {
    create_session(env).await;
    expect_code(select_sources(env, json!({"types": 2})).await, 0);
    env.add_indicator().await;
}

async fn effect_records(env: &FakeEnv) -> Vec<(Id, EffectKey, Option<Id>, Option<Id>)> {
    let state = env.backend.state.lock().await;
    state
        .effects
        .values()
        .map(|record| {
            (
                record.effect.grant.clone(),
                record.effect.clone(),
                record.capture.clone(),
                record.media.clone(),
            )
        })
        .collect()
}

fn test_peer() -> (
    PeerLink,
    tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>,
) {
    PeerLink::test_link(std::process::id(), 0, Id::new_random())
}

#[tokio::test]
async fn app_share_requires_an_active_indicator_before_prompting() {
    let env = FakeEnv::new();
    create_session(&env).await;
    expect_code(select_sources(&env, json!({"types": 2})).await, 0);
    let outcome = start_screencast(&env).await;
    expect_code(outcome, 2);
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
    assert!(env.state.lock().unwrap().capture_starts.is_empty());
}

#[tokio::test]
async fn single_window_app_share_returns_only_the_approved_node_and_exposes_viewing_row() {
    let env = FakeEnv::new();
    prepare_app_share(&env).await;
    let outcome = start_screencast(&env).await;
    let results = ok_results(outcome);
    match results.values.get("streams") {
        Some(crate::backend::ResultValue::Streams(streams)) => {
            assert_eq!(streams.len(), 1);
            assert_eq!(streams[0].node, 101);
            assert_eq!(streams[0].source_type, 2);
        }
        other => panic!("expected streams, got {other:?}"),
    }
    assert_eq!(result_u32(&results, "persist_mode"), 0);
    {
        let state = env.state.lock().unwrap();
        assert_eq!(
            state.open_prompt_calls[0].1,
            crate::protocol::PromptKind::Video
        );
        assert_eq!(state.capture_starts.len(), 1);
        assert_eq!(
            state.capture_starts[0].request.kind,
            crate::protocol::EffectKind::Video
        );
        assert_eq!(state.capture_starts[0].request.windows.len(), 1);
        assert_eq!(state.media_prepares.len(), 1);
        assert_eq!(state.media_enables.len(), 1);
        assert!(state.media_enables[0].2.is_none());
        assert!(state.prepare_input_calls.is_empty());
    }
    let backend = env.backend.state.lock().await;
    let record = backend.effects.values().next().unwrap();
    assert_eq!(record.class, EffectClass::AppShare);
    assert!(record.view_only);
    assert!(!record.input_required);
    let context = env.context();
    let rows = backend
        .shares
        .visible_rows(&context, env.clock.now_ns())
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, ShareState::Viewing);
    assert_eq!(rows[0].app_label, "Test App");
}

#[tokio::test]
async fn select_sources_refuses_monitor_multi_source_persistence_and_unknown_cursor_modes() {
    let env = FakeEnv::new();
    create_session(&env).await;
    for options in [
        json!({}),
        json!({"types": 1}),
        json!({"types": 3}),
        json!({"types": "2"}),
        json!({"types": 2, "multiple": true}),
        json!({"types": 2, "multiple": "no"}),
        json!({"types": 2, "persist_mode": 1}),
        json!({"types": 2, "persist_mode": "0"}),
        json!({"types": 2, "cursor_mode": "1"}),
    ] {
        expect_code(select_sources(&env, options).await, 2);
    }
    expect_code(
        select_sources(&env, json!({"types": 2, "cursor_mode": 2})).await,
        2,
    );
    assert!(env.backend.state.lock().await.sessions[SC_SESSION].closed);
}

#[tokio::test]
async fn a_changed_portal_generation_is_stale_for_the_original_session() {
    let env = FakeEnv::new();
    create_session(&env).await;
    let context = env.context();
    env.state.lock().unwrap().routes.insert(
        Interface::ScreenCast,
        crate::test_support::route_for(&context, Interface::ScreenCast, ":1.42"),
    );
    expect_code(select_sources(&env, json!({"types": 2})).await, 2);
}

#[tokio::test]
async fn local_recording_uses_the_recorder_evidence_and_creates_no_app_share_row() {
    let env = FakeEnv::new();
    let recorder_generation = Id::new_random();
    let shell_role_instance = Id::new_random();
    env.state.lock().unwrap().recording_facts = Some(RecordingFacts {
        shell_role_instance: shell_role_instance.clone(),
        recorder_generation: recorder_generation.clone(),
    });
    create_session(&env).await;
    expect_code(select_sources(&env, json!({"types": 2})).await, 0);
    let call = env.new_call(
        Interface::ScreenCast,
        "Start",
        "/org/freedesktop/portal/desktop/request/1_500/start",
        Some(SC_SESSION),
        Some("wayland:1"),
        json!({}),
    );
    let serial = call.dispatch_serial;
    env.with_origin(serial, |origin| {
        origin.recording = Some(RecordingArm {
            arm: Id::new_random(),
            recorder_generation: recorder_generation.clone(),
        });
    });
    let outcome = env.backend.handle_standard(call, RequestGate::new()).await;
    let results = ok_results(outcome);
    match results.values.get("streams") {
        Some(crate::backend::ResultValue::Streams(streams)) => assert_eq!(streams[0].node, 101),
        other => panic!("expected streams, got {other:?}"),
    }
    let backend = env.backend.state.lock().await;
    let record = backend.effects.values().next().unwrap();
    assert_eq!(record.class, EffectClass::LocalRecording);
    assert!(record.share.is_none());
    assert_eq!(
        record.recording.as_ref().unwrap().shell_role_instance,
        shell_role_instance
    );
    let context = env.context();
    let rows = backend
        .shares
        .visible_rows(&context, env.clock.now_ns())
        .unwrap();
    assert!(rows.is_empty());
    drop(backend);

    let (peer, _rx) = test_peer();
    let media = effect_records(&env).await[0].3.clone().unwrap();
    let grant = effect_records(&env).await[0].0.clone();
    let effect = effect_records(&env).await[0].1.clone();
    let value = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "read_portal_video_class",
            json!({"effect": effect, "media": media}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(value["class"], "local_recording");
    assert_eq!(value["ready"], true);

    // Losing recorder authority must seal the effect and report not ready.
    env.state.lock().unwrap().recording_error = Some(Reason::AuthorityUnavailable);
    let value = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "read_portal_video_class",
            json!({"effect": effect, "media": media}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(value["ready"], false);
    assert!(env.backend.state.lock().await.effects[&grant].revoked);
}

#[tokio::test]
async fn a_prepared_recording_that_fails_verification_is_not_downgraded_to_app_share() {
    let env = FakeEnv::new();
    create_session(&env).await;
    expect_code(select_sources(&env, json!({"types": 2})).await, 0);
    env.add_indicator().await;
    let call = env.new_call(
        Interface::ScreenCast,
        "Start",
        "/org/freedesktop/portal/desktop/request/1_500/start",
        Some(SC_SESSION),
        Some("wayland:1"),
        json!({}),
    );
    let serial = call.dispatch_serial;
    env.with_origin(serial, |origin| {
        origin.recording = Some(RecordingArm {
            arm: Id::new_random(),
            recorder_generation: Id::new_random(),
        });
    });
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
    assert!(env.state.lock().unwrap().capture_starts.is_empty());
}

#[tokio::test]
async fn wrong_parent_and_bad_origin_never_prompt_for_start() {
    let env = FakeEnv::new();
    prepare_app_share(&env).await;
    env.state.lock().unwrap().parent_results.push_back(Ok(None));
    expect_code(start_screencast(&env).await, 2);
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());

    let env = FakeEnv::new();
    prepare_app_share(&env).await;
    let call = env.new_call(
        Interface::ScreenCast,
        "Start",
        "/org/freedesktop/portal/desktop/request/1_500/start",
        Some(SC_SESSION),
        Some("wayland:1"),
        json!({}),
    );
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
async fn parent_window_disappearing_before_activation_stops_the_prepared_capture() {
    let env = FakeEnv::new();
    prepare_app_share(&env).await;
    let window = env.state.lock().unwrap().sources[0].key.clone();
    {
        let mut state = env.state.lock().unwrap();
        state.parent_results.push_back(Ok(Some(window.clone())));
        state.parent_results.push_back(Ok(Some(window.clone())));
        state.parent_results.push_back(Ok(None));
    }
    expect_code(start_screencast(&env).await, 2);
    assert_eq!(env.state.lock().unwrap().capture_stop_calls.len(), 1);
    assert!(env.state.lock().unwrap().media_enables.is_empty());
    assert!(env.backend.state.lock().await.effects.is_empty());
}

#[tokio::test]
async fn media_preparing_a_node_outside_the_confirmed_window_fails_and_stops_capture() {
    let env = FakeEnv::new();
    prepare_app_share(&env).await;
    let other = window_b(&env.context());
    env.state.lock().unwrap().media_streams_override = Some(vec![StreamNode {
        node: 202,
        window: other,
    }]);
    expect_code(start_screencast(&env).await, 2);
    assert_eq!(env.state.lock().unwrap().capture_stop_calls.len(), 1);
    assert!(env.state.lock().unwrap().media_enables.is_empty());
    assert!(env.backend.state.lock().await.effects.is_empty());
}

#[tokio::test]
async fn open_remote_report_delivery_and_abort_follow_the_frontend_protocol() {
    let env = FakeEnv::new();
    prepare_app_share(&env).await;
    let outcome = start_screencast(&env).await;
    assert!(matches!(outcome, StandardOutcome::Response { code: 0, .. }));
    let (grant, effect, _capture, media) = effect_records(&env).await.remove(0);
    let media = media.unwrap();
    let (peer, _rx) = test_peer();
    let open_id = Id::new_random();
    let (opened, fds) = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "open_portal_remote",
            json!({"effect": effect, "open_id": open_id}),
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(fds.len(), 1);
    assert_eq!(opened["handle_kind"], "portal_video_connection");
    assert_eq!(opened["media"], json!(media));
    assert_eq!(opened["open_id"], json!(open_id));

    let duplicate = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "open_portal_remote",
            json!({"effect": effect, "open_id": open_id}),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(duplicate.reason, Reason::Conflict);

    env.backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "report_portal_delivery",
            json!({"effect": effect, "media": media, "open_id": open_id, "result": "sent"}),
            Vec::new(),
        )
        .await
        .unwrap();
    let delivery = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "read_portal_delivery",
            json!({"effect": effect, "media": media, "open_id": open_id}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(delivery["result"], "sent");
    // Repeating the same report reads the original conclusion.
    env.backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "report_portal_delivery",
            json!({"effect": effect, "media": media, "open_id": open_id, "result": "sent"}),
            Vec::new(),
        )
        .await
        .unwrap();
    let conflict = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "report_portal_delivery",
            json!({"effect": effect, "media": media, "open_id": open_id, "result": "aborted"}),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(conflict.reason, Reason::Conflict);

    // A second connection that is aborted is closed without being reported sent.
    let open_aborted = Id::new_random();
    env.backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "open_portal_remote",
            json!({"effect": effect, "open_id": open_aborted}),
            Vec::new(),
        )
        .await
        .unwrap();
    env.backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "report_portal_delivery",
            json!({"effect": effect, "media": media, "open_id": open_aborted, "result": "aborted"}),
            Vec::new(),
        )
        .await
        .unwrap();
    let delivery = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "read_portal_delivery",
            json!({"effect": effect, "media": media, "open_id": open_aborted}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(delivery["result"], "aborted");
    assert!(env
        .state
        .lock()
        .unwrap()
        .media_closes
        .iter()
        .any(|(_, _, id)| id == &open_aborted));
    let _ = grant;
}

#[tokio::test]
async fn report_sent_with_mismatched_streams_or_cookie_is_sealed_and_not_delivered() {
    let env = FakeEnv::new();
    prepare_app_share(&env).await;
    let outcome = start_screencast(&env).await;
    assert!(matches!(outcome, StandardOutcome::Response { code: 0, .. }));
    let (_grant, effect, _capture, media) = effect_records(&env).await.remove(0);
    let media = media.unwrap();
    let (peer, _rx) = test_peer();
    let open_id = Id::new_random();
    env.backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "open_portal_remote",
            json!({"effect": effect, "open_id": open_id}),
            Vec::new(),
        )
        .await
        .unwrap();
    env.state.lock().unwrap().media_remote_streams = Some(vec![999]);
    let error = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "report_portal_delivery",
            json!({"effect": effect, "media": media, "open_id": open_id, "result": "sent"}),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.reason, Reason::NotAuthorized);
    assert!(env
        .state
        .lock()
        .unwrap()
        .media_closes
        .iter()
        .any(|(_, _, id)| id == &open_id));
    let delivery = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "read_portal_delivery",
            json!({"effect": effect, "media": media, "open_id": open_id}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(delivery["result"], "aborted");
}

#[tokio::test]
async fn local_recording_allows_one_delivered_connection_and_serves_recorder_readback() {
    let env = FakeEnv::new();
    let recorder_generation = Id::new_random();
    env.state.lock().unwrap().recording_facts = Some(RecordingFacts {
        shell_role_instance: Id::new_random(),
        recorder_generation: recorder_generation.clone(),
    });
    create_session(&env).await;
    expect_code(select_sources(&env, json!({"types": 2})).await, 0);
    let call = env.new_call(
        Interface::ScreenCast,
        "Start",
        "/org/freedesktop/portal/desktop/request/1_500/start",
        Some(SC_SESSION),
        Some("wayland:1"),
        json!({}),
    );
    let serial = call.dispatch_serial;
    env.with_origin(serial, |origin| {
        origin.recording = Some(RecordingArm {
            arm: Id::new_random(),
            recorder_generation: recorder_generation.clone(),
        });
    });
    let outcome = env.backend.handle_standard(call, RequestGate::new()).await;
    assert!(matches!(outcome, StandardOutcome::Response { code: 0, .. }));
    let (grant, effect, capture, media) = effect_records(&env).await.remove(0);
    let media = media.unwrap();
    let capture = capture.unwrap();
    let (peer, _rx) = test_peer();
    let open_id = Id::new_random();
    env.backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "open_portal_remote",
            json!({"effect": effect, "open_id": open_id}),
            Vec::new(),
        )
        .await
        .unwrap();
    let second = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "open_portal_remote",
            json!({"effect": effect, "open_id": Id::new_random()}),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(second.reason, Reason::Conflict);
    env.backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "report_portal_delivery",
            json!({"effect": effect, "media": media, "open_id": open_id, "result": "sent"}),
            Vec::new(),
        )
        .await
        .unwrap();
    let capture_ref = CaptureRef {
        context: env.context(),
        portal_generation: env.route(Interface::ScreenCast).portal_generation,
        frontend: env.route(Interface::ScreenCast).frontend,
        sender: effect.request.sender.clone(),
        start_request: effect.request.request.clone(),
        session: effect.request.session.clone().unwrap(),
    };
    let value = env
        .backend
        .handle_private(
            PrivateEndpointKind::RecordingBackend,
            &peer,
            "read_capture_effect",
            json!({"capture": capture_ref}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(value["state"], "open");
    assert_eq!(value["stream_ids"], json!([101]));
    assert_eq!(value["remote_cookie"], "77");
    assert!(value.get("expires_at_ns").is_some());

    let mut bad_ref = capture_ref.clone();
    bad_ref.sender = ":1.999".into();
    let error = env
        .backend
        .handle_private(
            PrivateEndpointKind::RecordingBackend,
            &peer,
            "read_capture_effect",
            json!({"capture": bad_ref}),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.reason, Reason::NotAvailable);

    // Session close with no writer proof stays closing; one proof is not
    // enough, and both original writer proofs make it closed.
    env.backend.close_session(SC_SESSION).await.unwrap();
    let value = env
        .backend
        .handle_private(
            PrivateEndpointKind::RecordingBackend,
            &peer,
            "read_capture_effect",
            json!({"capture": capture_ref}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(value["state"], "closing");

    let record = env.backend.state.lock().await.effects[&grant].clone();
    let host_generation = record.host_generation.clone().unwrap();
    let media_generation = record.media_generation.clone().unwrap();
    env.state.lock().unwrap().capture_readback = CaptureReadback {
        state: ResourceState::Closed,
        proof: Some(close_proof(
            &effect,
            CloseKind::Capture,
            &capture,
            &host_generation,
            10,
        )),
    };
    let value = env
        .backend
        .handle_private(
            PrivateEndpointKind::RecordingBackend,
            &peer,
            "read_capture_effect",
            json!({"capture": capture_ref}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(value["state"], "closing");
    env.state.lock().unwrap().video_readback = VideoReadback {
        state: ResourceState::Closed,
        proof: Some(close_proof(
            &effect,
            CloseKind::Media,
            &media,
            &media_generation,
            11,
        )),
        first_frame: Some(Counter::new(1)),
        layout_revision: Some(Counter::new(1)),
    };
    let value = env
        .backend
        .handle_private(
            PrivateEndpointKind::RecordingBackend,
            &peer,
            "read_capture_effect",
            json!({"capture": capture_ref}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(value["state"], "closed");
    assert!(value.get("stream_ids").is_none());
    assert!(value.get("remote_cookie").is_none());
}

#[tokio::test]
async fn close_evidence_only_accepts_matching_writer_proofs() {
    let env = FakeEnv::new();
    prepare_app_share(&env).await;
    let outcome = start_screencast(&env).await;
    assert!(matches!(outcome, StandardOutcome::Response { code: 0, .. }));
    let (grant, effect, capture, media) = effect_records(&env).await.remove(0);
    let capture = capture.unwrap();
    let media = media.unwrap();
    env.backend.close_session(SC_SESSION).await.unwrap();
    let record = env.backend.state.lock().await.effects[&grant].clone();
    let host_generation = record.host_generation.clone().unwrap();
    let media_generation = record.media_generation.clone().unwrap();
    assert_eq!(record.lifecycle, Lifecycle::Closing);
    let context = env.context();
    let rows = env
        .backend
        .state
        .lock()
        .await
        .shares
        .visible_rows(&context, env.clock.now_ns())
        .unwrap();
    assert_eq!(rows[0].state, ShareState::Closing);

    // Wrong writer generation is ignored.
    env.state.lock().unwrap().capture_readback = CaptureReadback {
        state: ResourceState::Closed,
        proof: Some(close_proof(
            &effect,
            CloseKind::Capture,
            &capture,
            &Id::new_random(),
            10,
        )),
    };
    env.backend.refresh_effect(&grant).await;
    assert_ne!(
        env.backend
            .state
            .lock()
            .await
            .shares
            .rows
            .values()
            .next()
            .unwrap()
            .state,
        ShareState::Closed
    );

    env.state.lock().unwrap().capture_readback = CaptureReadback {
        state: ResourceState::Closed,
        proof: Some(close_proof(
            &effect,
            CloseKind::Capture,
            &capture,
            &host_generation,
            10,
        )),
    };
    env.backend.refresh_effect(&grant).await;
    assert_ne!(
        env.backend
            .state
            .lock()
            .await
            .shares
            .rows
            .values()
            .next()
            .unwrap()
            .state,
        ShareState::Closed
    );
    env.state.lock().unwrap().video_readback = VideoReadback {
        state: ResourceState::Closed,
        proof: Some(close_proof(
            &effect,
            CloseKind::Media,
            &media,
            &media_generation,
            11,
        )),
        first_frame: Some(Counter::new(1)),
        layout_revision: Some(Counter::new(1)),
    };
    env.backend.refresh_effect(&grant).await;
    let rows = env
        .backend
        .state
        .lock()
        .await
        .shares
        .visible_rows(&context, env.clock.now_ns())
        .unwrap();
    assert_eq!(rows[0].state, ShareState::Closed);
}

#[tokio::test]
async fn private_media_and_frontend_ops_require_verified_peers() {
    let env = FakeEnv::new();
    prepare_app_share(&env).await;
    let outcome = start_screencast(&env).await;
    assert!(matches!(outcome, StandardOutcome::Response { code: 0, .. }));
    let (_grant, effect, _capture, media) = effect_records(&env).await.remove(0);
    let media = media.unwrap();
    let (peer, _rx) = test_peer();
    env.state.lock().unwrap().peer_error = Some(Reason::NotAuthorized);
    let error = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "open_portal_remote",
            json!({"effect": effect, "open_id": Id::new_random()}),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.reason, Reason::NotAuthorized);
    let error = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "read_portal_video_class",
            json!({"effect": effect, "media": media}),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.reason, Reason::NotAuthorized);
    let error = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "unknown_op",
            json!({}),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.reason, Reason::Unsupported);
}

#[tokio::test]
async fn media_class_ready_tracks_c38_indicator_for_app_share() {
    let env = FakeEnv::new();
    prepare_app_share(&env).await;
    let outcome = start_screencast(&env).await;
    assert!(matches!(outcome, StandardOutcome::Response { code: 0, .. }));
    let (_grant, effect, _capture, media) = effect_records(&env).await.remove(0);
    let media = media.unwrap();
    let (peer, _rx) = test_peer();
    let value = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "read_portal_video_class",
            json!({"effect": effect, "media": media}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(value["class"], "app_share");
    assert_eq!(value["ready"], true);
    env.backend.state.lock().await.indicators.clear();
    let value = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "read_portal_video_class",
            json!({"effect": effect, "media": media}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(value["ready"], false);
    assert!(!env.state.lock().unwrap().media_stops.is_empty());
}

#[tokio::test]
async fn unopenable_remote_delivery_marks_aborted_without_resending() {
    let env = FakeEnv::new();
    prepare_app_share(&env).await;
    let outcome = start_screencast(&env).await;
    assert!(matches!(outcome, StandardOutcome::Response { code: 0, .. }));
    let (_grant, effect, _capture, media) = effect_records(&env).await.remove(0);
    let media = media.unwrap();
    let (peer, _rx) = test_peer();
    let open_id = Id::new_random();
    env.backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "open_portal_remote",
            json!({"effect": effect, "open_id": open_id}),
            Vec::new(),
        )
        .await
        .unwrap();
    env.state.lock().unwrap().media_remote_error = Some(Reason::AuthorityUnavailable);
    let error = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "report_portal_delivery",
            json!({"effect": effect, "media": media, "open_id": open_id, "result": "sent"}),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.reason, Reason::AuthorityUnavailable);
    let delivery = env
        .backend
        .handle_private(
            PrivateEndpointKind::Peer,
            &peer,
            "read_portal_delivery",
            json!({"effect": effect, "media": media, "open_id": open_id}),
            Vec::new(),
        )
        .await
        .unwrap()
        .0;
    assert_eq!(delivery["result"], "aborted");
    let _ = DeliveryResult::Sent;
}
