#![allow(unused)]

use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::authority::{SeatloomAuthority, UnixFrontend, UnixHost, UnixMedia};
use crate::backend::Interface;
use crate::private::{spawn_private_listener, PeerLink, PrivateEndpointKind, PrivateHandler};
use crate::protocol::{
    Availability, Context, Counter, EffectKey, EffectKind, Endpoint, Id, PortalError, PortalResult,
    PromptChoice, PromptKind, PromptState, Reason, Ref, RequestKey, Route, SourceKind, WindowKey,
};
use crate::test_support::{memfd, window_a, FakeEnv};
use crate::transport::SeqPacketListener;
use crate::world::{
    Authority, BoundOrigin, CaptureReadback, CaptureRoute, CaptureRouteRecord, CaptureRoutes,
    CaptureStarted, CheckedOrigin, CheckedPeer, CheckedRole, Clock, ConsentResult, EffectFacts,
    FrontendAccess, FrontendOrigin, HostAccess, HostEndpoint, InputCaps, InputReadback,
    MediaAccess, PanelReadback, PanelRecord, PanelState, PeerProjection, PortalSelf,
    PrepareInputRequest, PreparedInput, PreparedVideo, PromptOpened, PromptReading,
    PublishServiceRequest, RecordingFacts, RemoteConnection, ResourceState, ServiceKind,
    SourceList, SourceWindow, StartCaptureRequest, StreamNode, SubmitInputRequest, VideoReadback,
};

type Responder = dyn Fn(&str, &Value) -> PortalResult<(Value, Vec<OwnedFd>)> + Send + Sync;

struct RecordingHandler {
    calls: Mutex<Vec<(String, Value, usize)>>,
    responder: Box<Responder>,
}

impl RecordingHandler {
    fn new(
        responder: impl Fn(&str, &Value) -> PortalResult<(Value, Vec<OwnedFd>)> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            responder: Box::new(responder),
        })
    }

    fn calls(&self) -> Vec<(String, Value, usize)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl PrivateHandler for RecordingHandler {
    async fn handle_private(
        &self,
        _endpoint: PrivateEndpointKind,
        _peer: &PeerLink,
        op: &str,
        args: Value,
        fds: Vec<OwnedFd>,
    ) -> PortalResult<(Value, Vec<OwnedFd>)> {
        self.calls
            .lock()
            .unwrap()
            .push((op.to_string(), args.clone(), fds.len()));
        (self.responder)(op, &args)
    }
}

fn spawn_peer(tag: &str, endpoint: PrivateEndpointKind, handler: Arc<RecordingHandler>) -> String {
    let _ = tag;
    let suffix = Id::new_random();
    let directory = std::env::temp_dir().join(format!(
        "lpa-{}-{}",
        std::process::id(),
        &suffix.as_str()[..8]
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("s").to_string_lossy().into_owned();
    let listener = SeqPacketListener::bind_listener(&path).unwrap();
    let _ = spawn_private_listener(
        listener,
        endpoint,
        handler,
        tokio::runtime::Handle::current(),
    );
    path
}

fn sample_request(route: &Route, session: &str) -> RequestKey {
    RequestKey {
        route: route.clone(),
        sender: ":1.500".into(),
        request: "/org/freedesktop/portal/desktop/request/1_500/start".into(),
        session: Some(session.into()),
    }
}

fn sample_effect(route: &Route, session: &str) -> EffectKey {
    EffectKey {
        request: sample_request(route, session),
        grant: Id::new_random(),
    }
}

fn sample_window(context: &Context) -> WindowKey {
    window_a(context)
}

fn sample_output_host() -> (Ref, Ref) {
    (
        Ref {
            kind: "output".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
        Ref {
            kind: "panel_host".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn seatloom_authority_serializes_private_contract_operations() {
    let env = FakeEnv::new();
    let context = env.context();
    let login = context.login.clone();
    let route = env.route(Interface::ScreenCast);
    let window = sample_window(&context);
    let effect = sample_effect(&route, "/org/freedesktop/portal/desktop/session/1_500/sc");
    let origin = Id::new_random();
    let prompt = Id::new_random();
    let consent = Id::new_random();
    let host_generation = Id::new_random();
    let media_generation = Id::new_random();
    let lease_generation = Id::new_random();
    let now = env.clock.now_ns();
    let responder_context = context.clone();
    let responder_window = window.clone();
    let responder_effect = effect.clone();
    let responder_login = login.clone();
    let responder_origin = origin.clone();
    let responder_prompt = prompt.clone();
    let responder_consent = consent.clone();
    let responder_host_generation = host_generation.clone();
    let responder_media_generation = media_generation.clone();
    let responder_lease_generation = lease_generation.clone();
    let responder_route = route.clone();
    let handler = RecordingHandler::new(move |op, args| {
        let expires = Counter::new(now + 60_000_000_000);
        match op {
            "read_portal_self" => Ok((
                serde_json::to_value(PortalSelf {
                    login: responder_login.clone(),
                    role_instance: Id::new_random(),
                    launch_generation: Id::new_random(),
                    contexts: vec![responder_context.clone()],
                })
                .unwrap(),
                Vec::new(),
            )),
            "read_portal_peers" => Ok((
                serde_json::to_value(PeerProjection {
                    frontends: vec![crate::world::FrontendPeer {
                        interface: "screencast".into(),
                        route: responder_route.clone(),
                        control: Endpoint {
                            socket_path: "/run/luwe/frontend.sock".into(),
                            generation: Id::new_random(),
                        },
                    }],
                    host: Availability::Unavailable {
                        reason: Reason::NotReady,
                    },
                    media: Availability::Unavailable {
                        reason: Reason::NotReady,
                    },
                })
                .unwrap(),
                Vec::new(),
            )),
            "check_portal_peer" => {
                let endpoint_generation = args
                    .get("endpoint_generation")
                    .cloned()
                    .and_then(|value| serde_json::from_value::<Id>(value).ok())
                    .unwrap_or_else(Id::new_random);
                Ok((
                    serde_json::to_value(CheckedPeer {
                        context: responder_context.clone(),
                        role: args["role"].as_str().unwrap().to_string(),
                        role_instance: Id::new_random(),
                        endpoint_generation,
                    })
                    .unwrap(),
                    Vec::new(),
                ))
            }
            "check_input_role" => Ok((
                serde_json::to_value(CheckedRole {
                    role_instance: Id::new_random(),
                    launch_generation: Id::new_random(),
                    expires_at_ns: expires,
                })
                .unwrap(),
                Vec::new(),
            )),
            "bind_portal_origin" => Ok((
                serde_json::to_value(BoundOrigin {
                    origin: responder_origin.clone(),
                    context: responder_context.clone(),
                })
                .unwrap(),
                Vec::new(),
            )),
            "check_portal_origin" => Ok((
                serde_json::to_value(CheckedOrigin {
                    request: responder_effect.request.clone(),
                    context: responder_context.clone(),
                    interface: "screencast".into(),
                    expires_at_ns: expires,
                })
                .unwrap(),
                Vec::new(),
            )),
            "check_portal_effect" => Ok((
                serde_json::to_value(crate::world::EffectFacts {
                    context: responder_context.clone(),
                    host_generation: responder_host_generation.clone(),
                    media_generation: Some(responder_media_generation.clone()),
                    expires_at_ns: expires,
                })
                .unwrap(),
                Vec::new(),
            )),
            "check_portal_recording" => Ok((
                serde_json::to_value(crate::world::RecordingFacts {
                    shell_role_instance: Id::new_random(),
                    recorder_generation: Id::new_random(),
                })
                .unwrap(),
                Vec::new(),
            )),
            "open_portal_prompt" => Ok((
                serde_json::to_value(PromptOpened {
                    prompt: responder_prompt.clone(),
                    expires_at_ns: expires,
                })
                .unwrap(),
                Vec::new(),
            )),
            "read_portal_prompt" => Ok((
                serde_json::to_value(PromptReading {
                    prompt: responder_prompt.clone(),
                    state: PromptState::Presented,
                    navigate: None,
                    consent: None,
                    reason: None,
                })
                .unwrap(),
                Vec::new(),
            )),
            "consume_portal_consent" => Ok((
                serde_json::to_value(ConsentResult {
                    expires_at_ns: expires,
                    choices: vec![PromptChoice {
                        item: Id::new_random(),
                        label: "Window A".into(),
                        window: Some(responder_window.clone()),
                        device: None,
                    }],
                })
                .unwrap(),
                Vec::new(),
            )),
            "read_portal_input_caps" => Ok((
                serde_json::to_value(InputCaps {
                    devices: 7,
                    lease_generation: responder_lease_generation.clone(),
                })
                .unwrap(),
                Vec::new(),
            )),
            "prepare_portal_input" => Ok((
                serde_json::to_value(PreparedInput {
                    source: Id::new_random(),
                    devices: args["devices"].as_u64().unwrap() as u32,
                    expires_at_ns: expires,
                })
                .unwrap(),
                Vec::new(),
            )),
            "read_portal_input" => Ok((
                serde_json::to_value(InputReadback {
                    state: ResourceState::Prepared,
                    proof: None,
                })
                .unwrap(),
                Vec::new(),
            )),
            "open_portal_eis" => Ok((
                json!({"handle_kind": "portal_eis_connection"}),
                vec![memfd(b"eis")],
            )),
            "submit_portal_input" => Ok((json!({"event_id": args["event_id"]}), Vec::new())),
            "read_capture_routes" => Ok((
                serde_json::to_value(CaptureRoutes {
                    cursor: Id::new_random(),
                    sequence: Counter::new(1),
                    record: CaptureRouteRecord {
                        login: responder_login.clone(),
                        routes: vec![CaptureRoute {
                            context: responder_context.clone(),
                            screencast: Availability::Bound {
                                value: Endpoint {
                                    socket_path: "/run/luwe/portal/backend.sock".into(),
                                    generation: Id::new_random(),
                                },
                            },
                            recording_backend_generation: Availability::Unavailable {
                                reason: Reason::NotReady,
                            },
                        }],
                    },
                })
                .unwrap(),
                Vec::new(),
            )),
            _ => Ok((json!({}), Vec::new())),
        }
    });

    let path = spawn_peer("seatloom", PrivateEndpointKind::Peer, handler.clone());
    let authority = SeatloomAuthority::connect(&path).unwrap();

    assert_eq!(
        authority.read_portal_self().await.unwrap().contexts,
        vec![context.clone()]
    );
    let peers = authority.read_portal_peers(&context).await.unwrap();
    assert_eq!(peers.frontends.len(), 1);
    let checked = authority
        .check_portal_peer(
            &context,
            "media",
            Some(&media_generation),
            Some(&route),
            memfd(b"peer"),
        )
        .await
        .unwrap();
    assert_eq!(checked.role, "media");
    assert_eq!(checked.endpoint_generation, media_generation);
    let role = authority
        .check_input_role(&context, "recorder", memfd(b"recorder"))
        .await
        .unwrap();
    assert_eq!(role.expires_at_ns, Counter::new(now + 60_000_000_000));
    let bound = authority
        .bind_portal_origin(&effect.request, "screencast", Some(memfd(b"origin")))
        .await
        .unwrap();
    assert_eq!(bound.origin, origin);
    assert_eq!(bound.context, context);
    assert_eq!(
        authority
            .check_portal_origin(&origin)
            .await
            .unwrap()
            .context,
        context
    );
    authority
        .bind_portal_effect(&effect, &origin, EffectKind::Video)
        .await
        .unwrap();
    let facts = authority
        .check_portal_effect(&effect, &origin)
        .await
        .unwrap();
    assert_eq!(facts.media_generation, Some(media_generation.clone()));
    assert_eq!(facts.host_generation, host_generation);
    let recording = authority
        .check_portal_recording(&origin, &Id::new_random())
        .await
        .unwrap();
    assert!(!recording.shell_role_instance.as_str().is_empty());
    let opened = authority
        .open_portal_prompt(
            &origin,
            crate::protocol::PromptKind::Video,
            &Counter::new(1),
            &[],
        )
        .await
        .unwrap();
    assert_eq!(opened.prompt, prompt);
    authority
        .set_portal_choices(&prompt, &Counter::new(2), &[])
        .await
        .unwrap();
    let reading = authority.read_portal_prompt(&prompt).await.unwrap();
    assert_eq!(reading.state, PromptState::Presented);
    authority.cancel_portal_prompt(&prompt).await.unwrap();
    let result = authority
        .consume_portal_consent(
            &origin,
            &consent,
            crate::protocol::PromptKind::Video,
            &Counter::new(1),
            &[Id::new_random()],
        )
        .await
        .unwrap();
    assert_eq!(result.choices.len(), 1);
    let caps = authority
        .read_portal_input_caps(&origin, &window)
        .await
        .unwrap();
    assert_eq!(caps.devices, 7);
    let prepared = authority
        .prepare_portal_input(&PrepareInputRequest {
            effect: effect.clone(),
            origin: origin.clone(),
            media: media_generation.clone(),
            window: window.clone(),
            devices: 3,
            lease_generation: lease_generation.clone(),
            consent: consent.clone(),
            revision: Counter::new(1),
            items: vec![Id::new_random()],
        })
        .await
        .unwrap();
    assert_eq!(prepared.devices, 3);
    let gate = authority
        .read_portal_input_gate(&effect, &prepared.source)
        .await
        .unwrap();
    assert_eq!(gate.state, ResourceState::Prepared);
    authority
        .stop_portal_input(&effect, &prepared.source)
        .await
        .unwrap();
    let eis = authority
        .open_portal_eis(&effect, &prepared.source)
        .await
        .unwrap();
    assert!(eis.as_raw_fd() >= 0);
    let event_id = Id::new_random();
    authority
        .submit_portal_input(&crate::world::SubmitInputRequest {
            effect: effect.clone(),
            source: prepared.source.clone(),
            event_id: event_id.clone(),
            event: json!({"method": "NotifyPointerMotion", "body": {"dx": 1.0, "dy": 2.0}}),
        })
        .await
        .unwrap();
    let routes = authority.read_capture_routes(&login).await.unwrap();
    assert_eq!(routes.record.routes.len(), 1);
    let endpoint = Endpoint {
        socket_path: "/run/luwe/portal/recording-backend.sock".into(),
        generation: Id::new_random(),
    };
    authority
        .publish_input_service(&PublishServiceRequest {
            context: context.clone(),
            kind: ServiceKind::RecordingBackend,
            endpoint: Availability::Bound {
                value: endpoint.clone(),
            },
            previous_generation: None,
            portal_generation: Some(Id::new_random()),
            backend_generation: None,
            backend_role_instance: None,
        })
        .await
        .unwrap();

    let calls = handler.calls();
    let find = |name: &str| {
        calls
            .iter()
            .find(|(op, _, _)| op == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    assert_eq!(find("read_portal_self").1, json!({}));
    assert_eq!(find("read_portal_peers").1["context"], json!(context));
    assert_eq!(find("check_portal_peer").1["handle_kind"], "process");
    assert_eq!(find("check_portal_peer").1["role"], "media");
    assert_eq!(find("check_portal_peer").1["route"], json!(route));
    assert_eq!(find("check_portal_peer").2, 1);
    assert_eq!(find("check_input_role").1["role"], "recorder");
    assert_eq!(find("check_input_role").2, 1);
    assert_eq!(
        find("bind_portal_origin").1["handle_kind"],
        "origin_process"
    );
    assert_eq!(find("bind_portal_origin").2, 1);
    assert_eq!(find("bind_portal_effect").1["kind"], "video");
    assert_eq!(
        find("prepare_portal_input").1,
        json!({
            "effect": effect,
            "origin": origin,
            "media": media_generation,
            "window": window,
            "devices": 3,
            "lease_generation": lease_generation,
            "consent": consent,
            "revision": "1",
            "items": find("prepare_portal_input").1["items"],
        })
    );
    assert_eq!(find("submit_portal_input").1["event_id"], json!(event_id));
    assert_eq!(find("read_capture_routes").1["login"], json!(login));
    assert_eq!(
        find("publish_input_service").1["previous_generation"],
        Value::Null
    );
    assert_eq!(
        find("publish_input_service").1["endpoint"]["state"],
        "bound"
    );
    assert_eq!(
        find("publish_input_service").1["endpoint"]["value"]["socket_path"],
        endpoint.socket_path
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn seatloom_authority_rejects_malformed_replies_and_missing_fds() {
    let handler = RecordingHandler::new(|op, _args| match op {
        "read_portal_self" => Ok((json!({}), Vec::new())),
        "read_portal_peers" => Ok((json!("not an object"), Vec::new())),
        "open_portal_eis" => Ok((json!({"handle_kind": "portal_eis_connection"}), Vec::new())),
        "submit_portal_input" => Ok((json!({"event_id": Id::new_random()}), Vec::new())),
        _ => Ok((json!({}), Vec::new())),
    });
    let path = spawn_peer("seatloom-bad", PrivateEndpointKind::Peer, handler);
    let authority = SeatloomAuthority::connect(&path).unwrap();
    assert_eq!(
        authority.read_portal_self().await.unwrap_err().reason,
        Reason::AuthorityUnavailable
    );
    let context = crate::shares::test_context();
    assert_eq!(
        authority
            .read_portal_peers(&context)
            .await
            .unwrap_err()
            .reason,
        Reason::AuthorityUnavailable
    );
    let effect = sample_effect(
        &Route {
            context: context.clone(),
            bus_instance: Id::new_random(),
            frontend: ":1.42".into(),
            portal_generation: Id::new_random(),
            backend_role_instance: Id::new_random(),
        },
        "/org/freedesktop/portal/desktop/session/1_500/sc",
    );
    assert_eq!(
        authority
            .open_portal_eis(&effect, &Id::new_random())
            .await
            .unwrap_err()
            .reason,
        Reason::NotAuthorized
    );
    assert_eq!(
        authority
            .submit_portal_input(&crate::world::SubmitInputRequest {
                effect,
                source: Id::new_random(),
                event_id: Id::new_random(),
                event: json!({"method": "NotifyPointerMotion", "body": {}}),
            })
            .await
            .unwrap_err()
            .reason,
        Reason::NotAuthorized
    );
    assert_eq!(
        SeatloomAuthority::connect("/nonexistent/luwe-portal/authority.sock")
            .err()
            .unwrap()
            .reason,
        Reason::AuthorityUnavailable
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unix_frontend_host_and_media_adapters_verify_peers_and_forward_messages() {
    let env = FakeEnv::new();
    let context = env.context();
    let route = env.route(Interface::ScreenCast);
    let window = sample_window(&context);
    let effect = sample_effect(&route, "/org/freedesktop/portal/desktop/session/1_500/sc");
    let media = Id::new_random();
    let capture = Id::new_random();
    let (output, panel_host) = sample_output_host();
    let shell_role_instance = Id::new_random();
    let now = env.clock.now_ns();

    let origin_route = route.clone();
    let origin_request = effect.request.clone();
    let frontend_handler = RecordingHandler::new(move |op, _args| match op {
        "read_portal_origin" => {
            let origin = FrontendOrigin {
                request: origin_request.clone(),
                app_label: "Test App".into(),
                interface: "screencast".into(),
                method: "Start".into(),
                parent_window: "wayland:1".into(),
                expires_at_ns: Counter::new(now + 60_000_000_000),
                recording: None,
            };
            let mut value = serde_json::to_value(origin).unwrap();
            value["handle_kind"] = json!("origin_process");
            Ok((value, vec![memfd(b"origin")]))
        }
        "bind_portal_video" => Ok((json!({}), Vec::new())),
        _ => Err(PortalError::new(Reason::Unsupported)),
    });

    let host_window = window.clone();
    let host_context = context.clone();
    let host_output = output.clone();
    let host_panel = panel_host.clone();
    let host_capture = capture.clone();
    let host_media = media.clone();
    let host_role = shell_role_instance.clone();
    let host_handler = RecordingHandler::new(move |op, _args| {
        let expires = Counter::new(now + 60_000_000_000);
        match op {
            "check_portal_parent" => Ok((json!({"parent": host_window}), Vec::new())),
            "read_portal_sources" => Ok((
                serde_json::to_value(SourceList {
                    revision: Counter::new(1),
                    windows: vec![SourceWindow {
                        key: host_window.clone(),
                        label: "Window A".into(),
                    }],
                })
                .unwrap(),
                Vec::new(),
            )),
            "start_portal_capture" => Ok((
                serde_json::to_value(CaptureStarted {
                    capture: host_capture.clone(),
                    expires_at_ns: expires,
                })
                .unwrap(),
                Vec::new(),
            )),
            "take_portal_still" => Ok((
                json!({"handle_kind": "portal_still"}),
                vec![memfd(b"still")],
            )),
            "stop_portal_capture" => Ok((json!({}), Vec::new())),
            "read_portal_capture" => Ok((
                serde_json::to_value(CaptureReadback {
                    state: ResourceState::Active,
                    proof: None,
                })
                .unwrap(),
                Vec::new(),
            )),
            "read_portal_input" => Ok((
                serde_json::to_value(InputReadback {
                    state: ResourceState::Prepared,
                    proof: None,
                })
                .unwrap(),
                Vec::new(),
            )),
            "read_portal_panel" | "subscribe_portal_panel" => Ok((
                serde_json::to_value(PanelReadback {
                    cursor: Id::new_random(),
                    sequence: Counter::new(1),
                    record: PanelRecord {
                        context: host_context.clone(),
                        output: host_output.clone(),
                        host: host_panel.clone(),
                        host_generation: Id::new_random(),
                        shell_role_instance: host_role.clone(),
                        layout_revision: Counter::new(1),
                        state: PanelState::Mapped,
                    },
                })
                .unwrap(),
                Vec::new(),
            )),
            _ => Err(PortalError::new(Reason::Unsupported)),
        }
    });

    let media_id = media.clone();
    let media_window = window.clone();
    let media_handler = RecordingHandler::new(move |op, args| {
        let expires = Counter::new(now + 60_000_000_000);
        match op {
            "prepare_portal_video" => Ok((
                serde_json::to_value(PreparedVideo {
                    media: media_id.clone(),
                    streams: vec![StreamNode {
                        node: 101,
                        window: media_window.clone(),
                    }],
                    expires_at_ns: expires,
                })
                .unwrap(),
                Vec::new(),
            )),
            "issue_portal_remote" => Ok((
                json!({
                    "media": media_id,
                    "open_id": args["open_id"],
                    "handle_kind": "portal_video_connection",
                }),
                vec![memfd(b"video")],
            )),
            "read_portal_remote" => Ok((
                serde_json::to_value(RemoteConnection {
                    open_id: serde_json::from_value(args["open_id"].clone()).unwrap(),
                    remote_cookie: Counter::new(77),
                    stream_ids: vec![101],
                    expires_at_ns: expires,
                })
                .unwrap(),
                Vec::new(),
            )),
            "close_portal_remote" | "enable_portal_video" | "stop_portal_video" => {
                Ok((json!({}), Vec::new()))
            }
            "read_portal_video" => Ok((
                serde_json::to_value(VideoReadback {
                    state: ResourceState::Active,
                    proof: None,
                    first_frame: Some(Counter::new(1)),
                    layout_revision: Some(Counter::new(1)),
                })
                .unwrap(),
                Vec::new(),
            )),
            _ => Err(PortalError::new(Reason::Unsupported)),
        }
    });

    let frontend_path = spawn_peer(
        "frontend",
        PrivateEndpointKind::Peer,
        frontend_handler.clone(),
    );
    let host_path = spawn_peer("host", PrivateEndpointKind::Peer, host_handler.clone());
    let media_path = spawn_peer("media", PrivateEndpointKind::Peer, media_handler.clone());
    {
        let mut state = env.state.lock().unwrap();
        let peers = state.peers.get_mut(&context).unwrap();
        for frontend in peers.frontends.iter_mut() {
            frontend.control = Endpoint {
                socket_path: frontend_path.clone(),
                generation: Id::new_random(),
            };
        }
        peers.host = Availability::Bound {
            value: HostEndpoint {
                control: Endpoint {
                    socket_path: host_path.clone(),
                    generation: Id::new_random(),
                },
                panel_wayland: Availability::Unavailable {
                    reason: Reason::NotReady,
                },
                host_generation: Id::new_random(),
            },
        };
        peers.media = Availability::Bound {
            value: Endpoint {
                socket_path: media_path.clone(),
                generation: Id::new_random(),
            },
        };
    }

    let authority: Arc<dyn Authority> = env.authority.clone();
    let frontend = UnixFrontend {
        authority: authority.clone(),
    };
    let host = UnixHost {
        authority: authority.clone(),
    };
    let media_access = UnixMedia {
        authority: authority.clone(),
    };

    let observation = frontend
        .read_portal_origin(&route, "screencast", 42)
        .await
        .unwrap();
    assert_eq!(observation.origin.app_label, "Test App");
    assert!(observation.pidfd.is_some());
    frontend
        .bind_portal_video(&route, &effect, &media)
        .await
        .unwrap();

    let parent = host
        .check_portal_parent(&route, &Id::new_random(), "wayland:1")
        .await
        .unwrap();
    assert_eq!(parent, Some(window.clone()));
    let sources = host
        .read_portal_sources(&route, &Id::new_random(), SourceKind::Screencast)
        .await
        .unwrap();
    assert_eq!(sources.windows[0].key, window);
    let started = host
        .start_portal_capture(
            &route,
            &StartCaptureRequest {
                effect: effect.clone(),
                origin: Id::new_random(),
                kind: EffectKind::Video,
                consent: Id::new_random(),
                revision: Counter::new(1),
                items: vec![Id::new_random()],
                windows: vec![window.clone()],
                expires_at_ns: Counter::new(now + 60_000_000_000),
            },
        )
        .await
        .unwrap();
    assert_eq!(started.capture, capture);
    let still = host
        .take_portal_still(&route, &effect, &capture)
        .await
        .unwrap();
    assert!(still.as_raw_fd() >= 0);
    host.stop_portal_capture(&route, &effect, &capture)
        .await
        .unwrap();
    let readback = host
        .read_portal_capture(&route, &effect, &capture)
        .await
        .unwrap();
    assert_eq!(readback.state, ResourceState::Active);
    let panel_request = crate::world::ReadPanelRequest {
        context: context.clone(),
        output: output.clone(),
        host: panel_host.clone(),
        shell_role_instance: shell_role_instance.clone(),
    };
    let panel = host
        .read_portal_panel(&context, &panel_request)
        .await
        .unwrap();
    assert_eq!(panel.record.shell_role_instance, shell_role_instance);
    let subscribed = host
        .subscribe_portal_panel(&context, &panel.cursor)
        .await
        .unwrap();
    assert_eq!(subscribed.record.context, context);
    let input_target = host
        .read_portal_input_target(&route, &effect, &Id::new_random())
        .await
        .unwrap();
    assert_eq!(input_target.state, ResourceState::Prepared);

    let prepared = media_access
        .prepare_portal_video(&route, &effect, &Id::new_random(), &capture)
        .await
        .unwrap();
    assert_eq!(prepared.media, media);
    let open_id = Id::new_random();
    let issued = media_access
        .issue_portal_remote(&route, &effect, &media, &open_id)
        .await
        .unwrap();
    assert_eq!(issued.media, media);
    assert_eq!(issued.open_id, open_id);
    assert_eq!(issued.handle_kind, "portal_video_connection");
    let remote = media_access
        .read_portal_remote(&route, &effect, &media, &open_id)
        .await
        .unwrap();
    assert_eq!(remote.remote_cookie, Counter::new(77));
    media_access
        .close_portal_remote(&route, &effect, &media, &open_id)
        .await
        .unwrap();
    media_access
        .enable_portal_video(&route, &effect, &media, Some(&Id::new_random()))
        .await
        .unwrap();
    media_access
        .stop_portal_video(&route, &effect, &media)
        .await
        .unwrap();
    let video = media_access
        .read_portal_video(&route, &effect, &media)
        .await
        .unwrap();
    assert_eq!(video.first_frame, Some(Counter::new(1)));

    let front_calls = frontend_handler.calls();
    assert!(front_calls
        .iter()
        .any(|(op, args, _)| op == "read_portal_origin" && args["dispatch_serial"] == 42));
    assert!(frontend_handler
        .calls()
        .iter()
        .any(|(op, args, _)| op == "bind_portal_video" && args["effect"] == json!(effect)));
    let host_calls = host_handler.calls();
    assert!(host_calls
        .iter()
        .any(|(op, args, _)| op == "read_portal_panel"
            && args["shell_role_instance"] == json!(shell_role_instance)));
    let media_calls = media_handler.calls();
    assert!(media_calls
        .iter()
        .any(|(op, args, _)| op == "issue_portal_remote" && args["open_id"] == json!(open_id)));

    env.state.lock().unwrap().peer_error = Some(Reason::NotAuthorized);
    let error = match frontend.read_portal_origin(&route, "screencast", 43).await {
        Err(error) => error,
        Ok(_) => panic!("expected peer verification failure"),
    };
    assert_eq!(error.reason, Reason::NotAuthorized);
    env.state
        .lock()
        .unwrap()
        .peers
        .get_mut(&context)
        .unwrap()
        .media = Availability::Unavailable {
        reason: Reason::NotReady,
    };
    env.state.lock().unwrap().peer_error = None;
    assert_eq!(
        media_access
            .read_portal_video(&route, &effect, &media)
            .await
            .unwrap_err()
            .reason,
        Reason::NotAvailable
    );
}
