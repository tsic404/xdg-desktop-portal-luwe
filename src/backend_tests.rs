#![allow(unused)]

use serde_json::json;

use crate::backend::{Interface, RequestGate, ResultValue, StandardOutcome};
use crate::protocol::{Availability, Counter, Endpoint, Id, Reason};
use crate::test_support::{expect_code, ok_results, route_for, window_b, FakeEnv, FakeSelection};
use crate::world::Clock;

fn screenshot_call(env: &FakeEnv) -> crate::backend::StandardCall {
    env.new_call(
        Interface::Screenshot,
        "Screenshot",
        "/org/freedesktop/portal/desktop/request/1_500/shot",
        None,
        Some("wayland:1"),
        json!({}),
    )
}

#[tokio::test]
async fn zero_dispatch_serial_is_rejected_before_lookup_or_prompt() {
    let env = FakeEnv::new();
    let mut call = screenshot_call(&env);
    call.dispatch_serial = 0;
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn ambiguous_route_claims_are_rejected_without_prompting() {
    let env = FakeEnv::new();
    let context = env.context();
    let duplicate = route_for(&context, Interface::Screenshot, ":1.42");
    env.state.lock().unwrap().peers_duplicate_route =
        Some((Interface::Screenshot, duplicate.clone()));
    let call = screenshot_call(&env);
    let serial = call.dispatch_serial;
    env.state
        .lock()
        .unwrap()
        .extra_claim_serials
        .insert(serial, vec![duplicate]);
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn mismatched_origin_method_session_or_label_is_rejected() {
    for mutate in [
        (|origin: &mut crate::test_support::OriginRule| origin.method = "OpenFile".into())
            as fn(&mut _),
        |origin: &mut crate::test_support::OriginRule| {
            origin.session = Some("/other/session".into())
        },
        |origin: &mut crate::test_support::OriginRule| origin.app_label.clear(),
        |origin: &mut crate::test_support::OriginRule| {
            origin.expires_at_ns = 1;
        },
    ] {
        let env = FakeEnv::new();
        let call = screenshot_call(&env);
        let serial = call.dispatch_serial;
        env.with_origin(serial, mutate);
        expect_code(
            env.backend.handle_standard(call, RequestGate::new()).await,
            2,
        );
        assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
    }
}

#[tokio::test]
async fn parent_window_disappearing_before_confirmation_fails_closed() {
    let env = FakeEnv::new();
    let window = env.state.lock().unwrap().sources[0].key.clone();
    {
        let mut state = env.state.lock().unwrap();
        state.parent_results.push_back(Ok(Some(window)));
        state.parent_results.push_back(Ok(None));
    }
    let call = screenshot_call(&env);
    expect_code(
        env.backend.handle_standard(call, RequestGate::new()).await,
        2,
    );
    assert!(env.state.lock().unwrap().capture_starts.is_empty());
}

#[tokio::test]
async fn duplicate_session_handles_and_closed_sessions_are_refused() {
    let env = FakeEnv::new();
    let session = "/org/freedesktop/portal/desktop/session/1_500/sc";
    let make = || {
        env.new_call(
            Interface::ScreenCast,
            "CreateSession",
            "/org/freedesktop/portal/desktop/request/1_500/create",
            Some(session),
            None,
            json!({}),
        )
    };
    expect_code(
        env.backend
            .handle_standard(make(), RequestGate::new())
            .await,
        0,
    );
    expect_code(
        env.backend
            .handle_standard(make(), RequestGate::new())
            .await,
        2,
    );
    env.backend.close_session(session).await.unwrap();
    let select = env.new_call(
        Interface::ScreenCast,
        "SelectSources",
        "/org/freedesktop/portal/desktop/request/1_500/select",
        Some(session),
        None,
        json!({"types": 2}),
    );
    expect_code(
        env.backend
            .handle_standard(select, RequestGate::new())
            .await,
        2,
    );
    assert_eq!(
        env.backend
            .close_session("/unknown/session")
            .await
            .unwrap_err()
            .reason,
        Reason::NotAvailable
    );
}

#[tokio::test]
async fn request_registration_and_close_wake_a_waiting_flow() {
    let env = FakeEnv::new();
    let gate = RequestGate::new();
    assert!(env.backend.register_request("/req/one", gate.clone()).await);
    assert!(
        !env.backend
            .register_request("/req/one", RequestGate::new())
            .await
    );
    let waiter = {
        let gate = gate.clone();
        tokio::spawn(async move { gate.wait_closed().await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    assert!(env.backend.close_request("/req/one").await);
    tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
        .await
        .expect("waiter wakes")
        .unwrap();
    env.backend.unregister_request("/req/one").await;
    assert!(!env.backend.close_request("/req/one").await);
}

#[tokio::test]
async fn unknown_standard_method_returns_failed_response() {
    let env = FakeEnv::new();
    let call = env.new_call(
        Interface::FileChooser,
        "Bogus",
        "/org/freedesktop/portal/desktop/request/1_500/bogus",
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
async fn publish_recording_backend_uses_the_current_screencast_route_generation() {
    let env = FakeEnv::new();
    let context = env.context();
    let endpoint = Endpoint {
        socket_path: "/run/luwe/portal/recording-backend.sock".into(),
        generation: Id::new_random(),
    };
    let generation = env
        .backend
        .publish_recording_backend(&context, endpoint.clone())
        .await
        .unwrap();
    {
        let state = env.state.lock().unwrap();
        assert_eq!(state.published_services.len(), 1);
        let published = &state.published_services[0];
        assert_eq!(published.kind, crate::world::ServiceKind::RecordingBackend);
        assert_eq!(published.portal_generation, Some(generation));
        assert!(published.previous_generation.is_none());
        assert!(published.backend_generation.is_none());
        assert!(published.backend_role_instance.is_none());
        assert_eq!(
            published.endpoint,
            Availability::Bound {
                value: endpoint.clone()
            }
        );
    }

    let next = Endpoint {
        socket_path: "/run/luwe/portal/recording-backend.sock".into(),
        generation: Id::new_random(),
    };
    env.backend
        .publish_recording_backend(&context, next.clone())
        .await
        .unwrap();
    let state = env.state.lock().unwrap();
    assert_eq!(state.published_services.len(), 2);
    assert_eq!(
        state.published_services[1].previous_generation,
        Some(endpoint.generation)
    );
}

#[tokio::test]
async fn publish_recording_backend_fails_closed_when_route_or_authority_is_missing() {
    let env = FakeEnv::new();
    let context = env.context();
    let endpoint = Endpoint {
        socket_path: "/run/luwe/portal/recording-backend.sock".into(),
        generation: Id::new_random(),
    };
    env.state.lock().unwrap().capture_routes_error = Some(Reason::AuthorityUnavailable);
    assert_eq!(
        env.backend
            .publish_recording_backend(&context, endpoint.clone())
            .await
            .unwrap_err()
            .reason,
        Reason::AuthorityUnavailable
    );
    env.state.lock().unwrap().capture_routes_error = None;
    env.state.lock().unwrap().publish_error = Some(Reason::NotAuthorized);
    assert_eq!(
        env.backend
            .publish_recording_backend(&context, endpoint.clone())
            .await
            .unwrap_err()
            .reason,
        Reason::NotAuthorized
    );
    let mut invalid = endpoint;
    invalid.socket_path = "relative".into();
    env.state.lock().unwrap().publish_error = None;
    assert_eq!(
        env.backend
            .publish_recording_backend(&context, invalid)
            .await
            .unwrap_err()
            .reason,
        Reason::InvalidArgument
    );
    let other = crate::shares::test_context();
    assert_eq!(
        env.backend
            .publish_recording_backend(
                &other,
                Endpoint {
                    socket_path: "/run/luwe/portal/recording-backend.sock".into(),
                    generation: Id::new_random(),
                }
            )
            .await
            .unwrap_err()
            .reason,
        Reason::NotAuthorized
    );
}

#[tokio::test]
async fn screencast_sources_unavailable_yields_not_ready() {
    let env = FakeEnv::new();
    let context = env.context();
    let routes = env
        .backend
        .world
        .authority
        .read_capture_routes(&context.login)
        .await
        .unwrap();
    let mut routes = routes;
    routes.record.routes[0].screencast = Availability::Unavailable {
        reason: Reason::NotReady,
    };
    env.state.lock().unwrap().capture_routes = Some(routes);
    let error = env
        .backend
        .publish_recording_backend(
            &context,
            Endpoint {
                socket_path: "/run/luwe/portal/recording-backend.sock".into(),
                generation: Id::new_random(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.reason, Reason::NotReady);
}

#[tokio::test]
async fn world_time_and_close_proof_helpers_match_the_original_effect() {
    let env = FakeEnv::new();
    let now = env.clock.now_ns();
    assert_eq!(env.world.now_ns(), now);
    assert!(!crate::world::World::expired(now + 1, now));
    assert!(crate::world::World::expired(now, now));

    let effect = crate::protocol::EffectKey {
        request: crate::protocol::RequestKey {
            route: env.route(Interface::ScreenCast),
            sender: ":1.500".into(),
            request: "/org/freedesktop/portal/desktop/request/1_500/start".into(),
            session: Some("/org/freedesktop/portal/desktop/session/1_500/sc".into()),
        },
        grant: Id::new_random(),
    };
    let capture = Id::new_random();
    let generation = Id::new_random();
    let proof = crate::test_support::close_proof(
        &effect,
        crate::protocol::CloseKind::Capture,
        &capture,
        &generation,
        now,
    );
    assert!(crate::world::World::close_proof_matches(
        &Some(proof.clone()),
        &effect,
        crate::protocol::CloseKind::Capture,
        &capture,
        Some(&generation),
    )
    .is_ok());
    assert!(crate::world::World::close_proof_matches(
        &None,
        &effect,
        crate::protocol::CloseKind::Capture,
        &capture,
        Some(&generation),
    )
    .is_err());
    assert!(crate::world::World::close_proof_matches(
        &Some(proof),
        &effect,
        crate::protocol::CloseKind::Media,
        &capture,
        Some(&generation),
    )
    .is_err());
}
