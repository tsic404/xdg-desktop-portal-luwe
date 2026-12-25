#![allow(unused)]

use std::time::Duration;

use serde_json::{json, Value};

use crate::backend::{Interface, RequestGate, StandardOutcome};
use crate::private::{PeerLink, PrivateEndpointKind, PrivateHandler};
use crate::protocol::{CloseKind, Context, Counter, Id, PortalError, PortalResult, Reason};
use crate::shares::ShareState;
use crate::test_support::{
    close_proof, expect_code, indicator_binding_json, ok_results, FakeEnv, FakeSelection,
};
use crate::world::{CaptureReadback, PanelState, ResourceState, VideoReadback as _};
use crate::world::{Clock, VideoReadback};

const SC_SESSION: &str = "/org/freedesktop/portal/desktop/session/1_500/sc";

fn shell_peer() -> (PeerLink, tokio::sync::mpsc::UnboundedReceiver<Value>) {
    PeerLink::test_link(std::process::id(), 0, Id::new_random())
}

async fn handle_shell(
    env: &FakeEnv,
    peer: &PeerLink,
    op: &str,
    args: Value,
) -> PortalResult<Value> {
    env.backend
        .handle_private(PrivateEndpointKind::Peer, peer, op, args, Vec::new())
        .await
        .map(|(value, _)| value)
}

async fn read_shares(env: &FakeEnv, peer: &PeerLink) -> PortalResult<Value> {
    handle_shell(
        env,
        peer,
        "read_portal_shares",
        json!({"context": env.context()}),
    )
    .await
}

async fn subscribe_shares(env: &FakeEnv, peer: &PeerLink, cursor: &str) -> PortalResult<Value> {
    handle_shell(
        env,
        peer,
        "subscribe_portal_shares",
        json!({"cursor": cursor}),
    )
    .await
}

async fn bind_indicator(env: &FakeEnv, peer: &PeerLink, cursor: &str) -> PortalResult<Value> {
    let (output, host) = indicator_binding_json();
    handle_shell(
        env,
        peer,
        "bind_portal_indicator",
        json!({
            "context": env.context(),
            "cursor": cursor,
            "output": output,
            "host": host,
        }),
    )
    .await
}

async fn create_sc_session(env: &FakeEnv) {
    let call = env.new_call(
        Interface::ScreenCast,
        "CreateSession",
        "/org/freedesktop/portal/desktop/request/1_500/create",
        Some(SC_SESSION),
        None,
        json!({}),
    );
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        0,
    );
    let call = env.new_call(
        Interface::ScreenCast,
        "SelectSources",
        "/org/freedesktop/portal/desktop/request/1_500/select",
        Some(SC_SESSION),
        None,
        json!({"types": 2}),
    );
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        0,
    );
}

async fn start_sc(env: &FakeEnv) -> StandardOutcome {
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

async fn bind_shell_indicator(env: &FakeEnv, peer: &PeerLink) -> (Value, Value) {
    let snapshot = read_shares(env, peer).await.unwrap();
    let cursor = snapshot["cursor"].as_str().unwrap().to_string();
    subscribe_shares(env, peer, &cursor).await.unwrap();
    bind_indicator(env, peer, &cursor).await.unwrap();
    (snapshot, json!(cursor))
}

async fn start_exposed_app_share(
    env: &FakeEnv,
    peer: &PeerLink,
) -> (Value, crate::protocol::EffectKey, Id, Id, Id) {
    create_sc_session(env).await;
    bind_shell_indicator(env, peer).await;
    let outcome = start_sc(env).await;
    assert!(matches!(outcome, StandardOutcome::Response { code: 0, .. }));
    let backend = env.backend.state.lock().await;
    let record = backend.effects.values().next().unwrap().clone();
    let capture = record.capture.clone().unwrap();
    let media = record.media.clone().unwrap();
    let effect = record.effect.clone();
    let grant = record.effect.grant.clone();
    drop(backend);
    let snapshot = read_shares(env, peer).await.unwrap();
    (snapshot, effect, grant, capture, media)
}

#[tokio::test]
async fn share_rows_do_not_appear_until_the_first_frame_is_published_then_stream_continuously() {
    let env = FakeEnv::new();
    create_sc_session(&env).await;
    let (peer, mut rx) = shell_peer();
    let snapshot = read_shares(&env, &peer).await.unwrap();
    assert_eq!(snapshot["record"]["rows"], json!([]));
    assert_eq!(snapshot["sequence"], "0");
    let cursor = snapshot["cursor"].as_str().unwrap().to_string();
    subscribe_shares(&env, &peer, &cursor).await.unwrap();
    bind_indicator(&env, &peer, &cursor).await.unwrap();
    // Waiting for the first frame publishes no active row.
    env.state.lock().unwrap().video_readback = VideoReadback {
        state: ResourceState::Active,
        proof: None,
        first_frame: None,
        layout_revision: None,
    };
    assert!(matches!(
        start_sc(&env).await,
        StandardOutcome::Response { code: 0, .. }
    ));
    let snapshot = read_shares(&env, &peer).await.unwrap();
    assert_eq!(snapshot["record"]["rows"], json!([]));
    assert!(rx.try_recv().is_err());
    // Publishing the first frame exposes exactly one viewing row and pushes
    // the next continuous sequence to the subscribed Shell.
    env.state.lock().unwrap().video_readback = VideoReadback {
        state: ResourceState::Active,
        proof: None,
        first_frame: Some(Counter::new(1)),
        layout_revision: Some(Counter::new(1)),
    };
    env.backend.refresh_context_effects(&env.context()).await;
    let event = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event["type"], "event");
    assert_eq!(event["topic"], "portal_shares");
    assert_eq!(event["sequence"], "1");
    assert_eq!(event["record"]["rows"][0]["state"], "viewing");
    let snapshot = read_shares(&env, &peer).await.unwrap();
    assert_eq!(snapshot["record"]["rows"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["record"]["rows"][0]["state"], "viewing");
    assert_eq!(snapshot["record"]["rows"][0]["app_label"], "Test App");
}

#[tokio::test]
async fn co_control_rows_are_never_downgraded_to_viewing_before_input_gates_activate() {
    let env = FakeEnv::new();
    let (peer, _rx) = shell_peer();
    let _ = bind_shell_indicator(&env, &peer).await;
    let rd_session = "/org/freedesktop/portal/desktop/session/1_500/rd";
    let create = env.new_call(
        Interface::RemoteDesktop,
        "CreateSession",
        "/org/freedesktop/portal/desktop/request/1_500/rd_create",
        Some(rd_session),
        None,
        json!({}),
    );
    expect_code(
        env.backend
            .handle_standard(create, RequestGate::new())
            .await,
        0,
    );
    let devices = env.new_call(
        Interface::RemoteDesktop,
        "SelectDevices",
        "/org/freedesktop/portal/desktop/request/1_500/rd_devices",
        Some(rd_session),
        None,
        json!({"types": 7}),
    );
    expect_code(
        env.backend
            .handle_standard(devices, RequestGate::new())
            .await,
        0,
    );
    let sources = env.new_call(
        Interface::ScreenCast,
        "SelectSources",
        "/org/freedesktop/portal/desktop/request/1_500/rd_sources",
        Some(rd_session),
        None,
        json!({"types": 2}),
    );
    expect_code(
        env.backend
            .handle_standard(sources, RequestGate::new())
            .await,
        0,
    );
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(FakeSelection::All);
    let start = env.new_call(
        Interface::RemoteDesktop,
        "Start",
        "/org/freedesktop/portal/desktop/request/1_500/rd_start",
        Some(rd_session),
        Some("wayland:1"),
        json!({}),
    );
    assert!(matches!(
        env.backend.handle_standard(start, RequestGate::new()).await,
        StandardOutcome::Response { code: 0, .. }
    ));
    // Gates are prepared only: neither viewing nor controlling may be shown.
    let snapshot = read_shares(&env, &peer).await.unwrap();
    assert_eq!(snapshot["record"]["rows"], json!([]));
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
    env.state.lock().unwrap().input_gate_readback = crate::world::InputReadback {
        state: ResourceState::Active,
        proof: None,
    };
    env.state.lock().unwrap().input_target_readback = crate::world::InputReadback {
        state: ResourceState::Active,
        proof: None,
    };
    env.backend.refresh_effect(&grant).await;
    let snapshot = read_shares(&env, &peer).await.unwrap();
    assert_eq!(snapshot["record"]["rows"][0]["state"], "controlling");
}

#[tokio::test]
async fn stop_share_merges_both_writer_proofs_and_is_idempotent_for_the_same_grant() {
    let env = FakeEnv::new();
    let (peer, _rx) = shell_peer();
    let (snapshot, effect, grant, capture, media) = start_exposed_app_share(&env, &peer).await;
    let share = snapshot["record"]["rows"][0]["share"]
        .as_str()
        .unwrap()
        .to_string();
    let grant_text = grant.as_str().to_string();
    let stop_args = json!({
        "context": env.context(),
        "share": share,
        "grant": grant_text,
    });
    let row = handle_shell(&env, &peer, "stop_portal_share", stop_args.clone())
        .await
        .unwrap();
    assert_eq!(row["state"], "closing");
    assert!(row.get("app_label").is_some());
    {
        let state = env.state.lock().unwrap();
        assert_eq!(state.capture_stop_calls.len(), 1);
        assert_eq!(state.media_stops.len(), 1);
    }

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
    let row = handle_shell(&env, &peer, "stop_portal_share", stop_args.clone())
        .await
        .unwrap();
    assert_eq!(row["state"], "closing");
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
    let row = handle_shell(&env, &peer, "stop_portal_share", stop_args)
        .await
        .unwrap();
    assert_eq!(row["state"], "closed");
    // Repeating the stop reads the same closed row and does not reopen it.
    let repeat = handle_shell(
        &env,
        &peer,
        "stop_portal_share",
        json!({
            "context": env.context(),
            "share": share,
            "grant": grant_text,
        }),
    )
    .await
    .unwrap();
    assert_eq!(repeat["state"], "closed");
    assert_eq!(env.state.lock().unwrap().capture_stop_calls.len(), 1);
    assert_eq!(env.state.lock().unwrap().media_stops.len(), 1);
}

#[tokio::test]
async fn stop_share_requires_the_exact_row_grant_and_context() {
    let env = FakeEnv::new();
    let (peer, _rx) = shell_peer();
    let (snapshot, _effect, grant, _capture, _media) = start_exposed_app_share(&env, &peer).await;
    let share = snapshot["record"]["rows"][0]["share"]
        .as_str()
        .unwrap()
        .to_string();
    let wrong_grant = handle_shell(
        &env,
        &peer,
        "stop_portal_share",
        json!({
            "context": env.context(),
            "share": share,
            "grant": Id::new_random(),
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(wrong_grant.reason, Reason::NotAuthorized);
    let unknown = handle_shell(
        &env,
        &peer,
        "stop_portal_share",
        json!({
            "context": env.context(),
            "share": Id::new_random(),
            "grant": grant,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(unknown.reason, Reason::NotAvailable);
    let wrong_context = handle_shell(
        &env,
        &peer,
        "stop_portal_share",
        json!({
            "context": crate::shares::test_context(),
            "share": share,
            "grant": grant,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(wrong_context.reason, Reason::NotAvailable);
}

#[tokio::test]
async fn locking_hides_details_seals_shares_and_unlock_only_reads_back_close_state() {
    let env = FakeEnv::new();
    let (peer, _rx) = shell_peer();
    let (snapshot, _effect, grant, _capture, _media) = start_exposed_app_share(&env, &peer).await;
    let share = snapshot["record"]["rows"][0]["share"]
        .as_str()
        .unwrap()
        .to_string();
    env.backend.lock_context(&env.context()).await;
    let error = read_shares(&env, &peer).await.unwrap_err();
    assert_eq!(error.reason, Reason::NotAuthorized);
    assert!(env.backend.state.lock().await.effects[&grant].revoked);
    env.backend.unlock_context(&env.context()).await;
    let snapshot = read_shares(&env, &peer).await.unwrap();
    assert_eq!(snapshot["record"]["rows"][0]["state"], "closing");
    // Old authorization is not restored by unlock.
    assert!(env.backend.state.lock().await.effects[&grant].revoked);
    let _ = share;
}

#[tokio::test]
async fn indicator_loss_seals_only_after_the_last_bound_indicator_is_gone() {
    let env = FakeEnv::new();
    let (peer, _rx) = shell_peer();
    create_sc_session(&env).await;
    let snapshot = read_shares(&env, &peer).await.unwrap();
    let cursor = snapshot["cursor"].as_str().unwrap().to_string();
    subscribe_shares(&env, &peer, &cursor).await.unwrap();
    bind_indicator(&env, &peer, &cursor).await.unwrap();
    let first_binding = env
        .backend
        .state
        .lock()
        .await
        .indicators
        .keys()
        .next()
        .unwrap()
        .clone();
    let snapshot = read_shares(&env, &peer).await.unwrap();
    let cursor2 = snapshot["cursor"].as_str().unwrap().to_string();
    subscribe_shares(&env, &peer, &cursor2).await.unwrap();
    bind_indicator(&env, &peer, &cursor2).await.unwrap();
    let bindings: Vec<Id> = env
        .backend
        .state
        .lock()
        .await
        .indicators
        .keys()
        .cloned()
        .collect();
    let second_binding = bindings
        .iter()
        .find(|binding| *binding != &first_binding)
        .unwrap()
        .clone();
    assert!(matches!(
        start_sc(&env).await,
        StandardOutcome::Response { code: 0, .. }
    ));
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
    env.backend.on_indicator_lost(&first_binding).await;
    assert!(!env.backend.state.lock().await.effects[&grant].revoked);
    env.backend.on_indicator_lost(&second_binding).await;
    assert!(env.backend.state.lock().await.effects[&grant].revoked);
    let snapshot = read_shares(&env, &peer).await.unwrap();
    assert_eq!(snapshot["record"]["rows"][0]["state"], "closing");
}

#[tokio::test]
async fn connection_loss_seals_its_indicator_dependent_share() {
    let env = FakeEnv::new();
    let (peer, _rx) = shell_peer();
    let (_snapshot, _effect, grant, _capture, _media) = start_exposed_app_share(&env, &peer).await;
    env.backend.connection_lost(&peer.connection_id).await;
    assert!(env.backend.state.lock().await.effects[&grant].revoked);
    assert!(env.backend.state.lock().await.indicators.is_empty());
}

#[tokio::test]
async fn closed_rows_are_retained_for_ten_minutes_and_then_pruned() {
    let env = FakeEnv::new();
    let (peer, _rx) = shell_peer();
    let (snapshot, effect, grant, capture, media) = start_exposed_app_share(&env, &peer).await;
    let share = snapshot["record"]["rows"][0]["share"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = handle_shell(
        &env,
        &peer,
        "stop_portal_share",
        json!({"context": env.context(), "share": share, "grant": grant}),
    )
    .await
    .unwrap();
    let record = env.backend.state.lock().await.effects[&grant].clone();
    env.state.lock().unwrap().capture_readback = CaptureReadback {
        state: ResourceState::Closed,
        proof: Some(close_proof(
            &effect,
            CloseKind::Capture,
            &capture,
            record.host_generation.as_ref().unwrap(),
            10,
        )),
    };
    env.state.lock().unwrap().video_readback = VideoReadback {
        state: ResourceState::Closed,
        proof: Some(close_proof(
            &effect,
            CloseKind::Media,
            &media,
            record.media_generation.as_ref().unwrap(),
            11,
        )),
        first_frame: Some(Counter::new(1)),
        layout_revision: Some(Counter::new(1)),
    };
    env.backend.refresh_effect(&grant).await;
    env.advance(599_000_000_000);
    let snapshot = read_shares(&env, &peer).await.unwrap();
    assert_eq!(snapshot["record"]["rows"][0]["state"], "closed");
    env.advance(2_000_000_000);
    let snapshot = read_shares(&env, &peer).await.unwrap();
    assert_eq!(snapshot["record"]["rows"], json!([]));
}

#[tokio::test]
async fn bind_indicator_requires_an_active_subscription_and_mapped_panel() {
    let env = FakeEnv::new();
    let (peer, _rx) = shell_peer();
    let snapshot = read_shares(&env, &peer).await.unwrap();
    let cursor = snapshot["cursor"].as_str().unwrap().to_string();
    // Reading without subscribing is not enough for bind.
    let error = bind_indicator(&env, &peer, &cursor).await.unwrap_err();
    assert_eq!(error.reason, Reason::NotAuthorized);
    subscribe_shares(&env, &peer, &cursor).await.unwrap();
    // Wrong ref kinds are invalid arguments.
    let error = handle_shell(
        &env,
        &peer,
        "bind_portal_indicator",
        json!({
            "context": env.context(),
            "cursor": cursor,
            "output": {"kind": "seat", "id": Id::new_random(), "generation": Id::new_random()},
            "host": {"kind": "panel_host", "id": Id::new_random(), "generation": Id::new_random()},
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(error.reason, Reason::InvalidArgument);
    // A panel that is attached but not actually mapped is not ready.
    env.state.lock().unwrap().panel_state = PanelState::Invalidated;
    let error = bind_indicator(&env, &peer, &cursor).await.unwrap_err();
    assert_eq!(error.reason, Reason::NotReady);
    env.state.lock().unwrap().panel_state = PanelState::Mapped;
    env.state.lock().unwrap().panel_error = Some(Reason::StaleGeneration);
    let error = bind_indicator(&env, &peer, &cursor).await.unwrap_err();
    assert_eq!(error.reason, Reason::StaleGeneration);
    env.state.lock().unwrap().panel_error = None;
    env.state.lock().unwrap().panel_subscribe_error = Some(Reason::NotReady);
    let error = bind_indicator(&env, &peer, &cursor).await.unwrap_err();
    assert_eq!(error.reason, Reason::NotReady);
}

#[tokio::test]
async fn subscriptions_reject_cross_connection_cursors_and_sequence_gaps() {
    let env = FakeEnv::new();
    let (peer, mut rx) = shell_peer();
    let (other_peer, _other_rx) = shell_peer();
    let snapshot = read_shares(&env, &peer).await.unwrap();
    let cursor = snapshot["cursor"].as_str().unwrap().to_string();
    let error = subscribe_shares(&env, &other_peer, &cursor)
        .await
        .unwrap_err();
    assert_eq!(error.reason, Reason::NotAuthorized);
    subscribe_shares(&env, &peer, &cursor).await.unwrap();
    // Force a sequence gap, which must emit resync_required and deactivate.
    {
        let mut backend = env.backend.state.lock().await;
        let share = Id::new_random();
        backend.shares.sequences.insert(env.context(), 5);
    }
    env.backend.publish_share_update(&env.context()).await;
    let resync = rx.try_recv().unwrap();
    assert_eq!(resync["type"], "resync");
    assert_eq!(resync["error"], "resync_required");
}

#[tokio::test]
async fn a_broken_share_subscription_seals_its_indicator_dependent_share() {
    let env = FakeEnv::new();
    let (peer, mut rx) = shell_peer();
    let (_snapshot, _effect, grant, _capture, _media) = start_exposed_app_share(&env, &peer).await;
    while rx.try_recv().is_ok() {}
    {
        let mut backend = env.backend.state.lock().await;
        backend.shares.sequences.insert(env.context(), 5);
    }
    env.backend.publish_share_update(&env.context()).await;
    let resync = rx.try_recv().unwrap();
    assert_eq!(resync["type"], "resync");
    assert_eq!(resync["error"], "resync_required");
    assert!(env.backend.state.lock().await.effects[&grant].revoked);
    assert!(env.backend.state.lock().await.indicators.is_empty());
    let snapshot = read_shares(&env, &peer).await.unwrap();
    assert_eq!(snapshot["record"]["rows"][0]["state"], "closing");
}

#[tokio::test]
async fn shell_reads_require_a_verified_shell_peer_and_valid_context() {
    let env = FakeEnv::new();
    let (peer, _rx) = shell_peer();
    env.state.lock().unwrap().peer_error = Some(Reason::NotAuthorized);
    let error = read_shares(&env, &peer).await.unwrap_err();
    assert_eq!(error.reason, Reason::NotAuthorized);
    env.state.lock().unwrap().peer_error = None;
    let error = handle_shell(
        &env,
        &peer,
        "read_portal_shares",
        json!({"context": crate::shares::test_context()}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.reason, Reason::NotAvailable);
}
