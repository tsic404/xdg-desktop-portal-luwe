//! Live clients for the Seatloom source-registration socket and the
//! domain-host/media/frontend private endpoints from C-35–C-39.

use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::backend::{Interface, PortalBackend};
use crate::private::PeerClient;
use crate::protocol::{
    Availability, Context, Counter, EffectKey, EffectKind, Endpoint, Id, PortalError, PortalResult,
    PromptChoice, PromptKind, Reason, Ref, RequestKey, Route, SourceKind, WindowKey,
};
use crate::transport::pidfd_for;
use crate::world::{
    Authority, BoundOrigin, CaptureReadback, CaptureRoutes, CaptureStarted, CheckedOrigin,
    CheckedPeer, CheckedRole, ConsentResult, EffectFacts, FrontendAccess, FrontendOrigin,
    InputCaps, InputReadback, IssuedConnection, MediaAccess, OriginObservation, PanelReadback,
    PeerProjection, PortalSelf, PrepareInputRequest, PreparedInput, PreparedVideo, PromptOpened,
    PromptReading, PublishServiceRequest, ReadPanelRequest, RecordingFacts, RemoteConnection,
    SourceList, StartCaptureRequest, SubmitInputRequest, VideoReadback,
};

fn parse_reply<T: DeserializeOwned>(value: Value) -> PortalResult<T> {
    serde_json::from_value(value).map_err(|_| {
        PortalError::with_detail(Reason::AuthorityUnavailable, "invalid authority reply")
    })
}

fn optional_fds(fds: Vec<OwnedFd>) -> Option<OwnedFd> {
    fds.into_iter().next()
}

pub struct SeatloomAuthority {
    client: Mutex<PeerClient>,
}

impl SeatloomAuthority {
    pub fn connect(path: &str) -> PortalResult<Arc<Self>> {
        let client = PeerClient::connect(path)?;
        Ok(Arc::new(Self {
            client: Mutex::new(client),
        }))
    }

    fn call(&self, op: &str, args: Value, fds: &[RawFd]) -> PortalResult<(Value, Vec<OwnedFd>)> {
        let guard = self
            .client
            .lock()
            .map_err(|_| PortalError::new(Reason::AuthorityUnavailable))?;
        guard.call(op, args, fds)
    }
}

#[async_trait]
impl Authority for SeatloomAuthority {
    async fn read_portal_self(&self) -> PortalResult<PortalSelf> {
        let (value, _) = self.call("read_portal_self", json!({}), &[])?;
        parse_reply(value)
    }

    async fn read_portal_peers(&self, context: &Context) -> PortalResult<PeerProjection> {
        let (value, _) = self.call("read_portal_peers", json!({ "context": context }), &[])?;
        parse_reply(value)
    }

    async fn check_portal_peer(
        &self,
        context: &Context,
        role: &str,
        endpoint_generation: Option<&Id>,
        route: Option<&Route>,
        peer_pidfd: OwnedFd,
    ) -> PortalResult<CheckedPeer> {
        let mut args = json!({
            "context": context,
            "role": role,
            "handle_kind": "process",
        });
        if let Some(generation) = endpoint_generation {
            args["endpoint_generation"] = json!(generation);
        }
        if let Some(route) = route {
            args["route"] = json!(route);
        }
        let (value, _) = self.call("check_portal_peer", args, &[peer_pidfd.as_raw_fd()])?;
        parse_reply(value)
    }

    async fn check_input_role(
        &self,
        context: &Context,
        role: &str,
        peer_pidfd: OwnedFd,
    ) -> PortalResult<CheckedRole> {
        let (value, _) = self.call(
            "check_input_role",
            json!({
                "context": context,
                "role": role,
                "handle_kind": "process",
            }),
            &[peer_pidfd.as_raw_fd()],
        )?;
        parse_reply(value)
    }

    async fn bind_portal_origin(
        &self,
        request: &RequestKey,
        interface: &str,
        origin_pidfd: Option<OwnedFd>,
    ) -> PortalResult<BoundOrigin> {
        let pidfd = origin_pidfd.ok_or_else(|| PortalError::new(Reason::Unauthenticated))?;
        let (value, _) = self.call(
            "bind_portal_origin",
            json!({
                "request": request,
                "interface": interface,
                "handle_kind": "origin_process",
            }),
            &[pidfd.as_raw_fd()],
        )?;
        parse_reply(value)
    }

    async fn check_portal_origin(&self, origin: &Id) -> PortalResult<CheckedOrigin> {
        let (value, _) = self.call("check_portal_origin", json!({ "origin": origin }), &[])?;
        parse_reply(value)
    }

    async fn bind_portal_effect(
        &self,
        effect: &EffectKey,
        origin: &Id,
        kind: EffectKind,
    ) -> PortalResult<()> {
        let (value, _) = self.call(
            "bind_portal_effect",
            json!({ "effect": effect, "origin": origin, "kind": kind }),
            &[],
        )?;
        let _: Value = parse_reply(value)?;
        Ok(())
    }

    async fn check_portal_effect(
        &self,
        effect: &EffectKey,
        origin: &Id,
    ) -> PortalResult<EffectFacts> {
        let (value, _) = self.call(
            "check_portal_effect",
            json!({ "effect": effect, "origin": origin }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn check_portal_recording(
        &self,
        origin: &Id,
        recorder_generation: &Id,
    ) -> PortalResult<RecordingFacts> {
        let (value, _) = self.call(
            "check_portal_recording",
            json!({ "origin": origin, "recorder_generation": recorder_generation }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn open_portal_prompt(
        &self,
        origin: &Id,
        kind: PromptKind,
        revision: &Counter,
        choices: &[PromptChoice],
    ) -> PortalResult<PromptOpened> {
        let (value, _) = self.call(
            "open_portal_prompt",
            json!({
                "origin": origin,
                "kind": kind,
                "revision": revision,
                "choices": choices,
            }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn set_portal_choices(
        &self,
        prompt: &Id,
        revision: &Counter,
        choices: &[PromptChoice],
    ) -> PortalResult<()> {
        let (value, _) = self.call(
            "set_portal_choices",
            json!({ "prompt": prompt, "revision": revision, "choices": choices }),
            &[],
        )?;
        let _: Value = parse_reply(value)?;
        Ok(())
    }

    async fn read_portal_prompt(&self, prompt: &Id) -> PortalResult<PromptReading> {
        let (value, _) = self.call("read_portal_prompt", json!({ "prompt": prompt }), &[])?;
        parse_reply(value)
    }

    async fn cancel_portal_prompt(&self, prompt: &Id) -> PortalResult<()> {
        let (value, _) = self.call("cancel_portal_prompt", json!({ "prompt": prompt }), &[])?;
        let _: Value = parse_reply(value)?;
        Ok(())
    }

    async fn consume_portal_consent(
        &self,
        origin: &Id,
        consent: &Id,
        kind: PromptKind,
        revision: &Counter,
        items: &[Id],
    ) -> PortalResult<ConsentResult> {
        let (value, _) = self.call(
            "consume_portal_consent",
            json!({
                "origin": origin,
                "consent": consent,
                "kind": kind,
                "revision": revision,
                "items": items,
            }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn read_portal_input_caps(
        &self,
        origin: &Id,
        window: &WindowKey,
    ) -> PortalResult<InputCaps> {
        let (value, _) = self.call(
            "read_portal_input_caps",
            json!({ "origin": origin, "window": window }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn prepare_portal_input(
        &self,
        request: &PrepareInputRequest,
    ) -> PortalResult<PreparedInput> {
        let (value, _) = self.call(
            "prepare_portal_input",
            json!({
                "effect": request.effect,
                "origin": request.origin,
                "media": request.media,
                "window": request.window,
                "devices": request.devices,
                "lease_generation": request.lease_generation,
                "consent": request.consent,
                "revision": request.revision,
                "items": request.items,
            }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn read_portal_input_gate(
        &self,
        effect: &EffectKey,
        source: &Id,
    ) -> PortalResult<InputReadback> {
        let (value, _) = self.call(
            "read_portal_input",
            json!({ "effect": effect, "source": source }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn stop_portal_input(&self, effect: &EffectKey, source: &Id) -> PortalResult<()> {
        let (value, _) = self.call(
            "stop_portal_input",
            json!({ "effect": effect, "source": source }),
            &[],
        )?;
        let _: Value = parse_reply(value)?;
        Ok(())
    }

    async fn open_portal_eis(&self, effect: &EffectKey, source: &Id) -> PortalResult<OwnedFd> {
        let (value, fds) = self.call(
            "open_portal_eis",
            json!({ "effect": effect, "source": source }),
            &[],
        )?;
        let result: Value = parse_reply(value)?;
        if result.get("handle_kind").and_then(Value::as_str) != Some("portal_eis_connection") {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        optional_fds(fds).ok_or_else(|| PortalError::new(Reason::NotAuthorized))
    }

    async fn submit_portal_input(&self, request: &SubmitInputRequest) -> PortalResult<()> {
        let (value, _) = self.call(
            "submit_portal_input",
            json!({
                "effect": request.effect,
                "source": request.source,
                "event_id": request.event_id,
                "event": request.event,
            }),
            &[],
        )?;
        let reply: Value = parse_reply(value)?;
        if reply.get("event_id") != Some(&json!(request.event_id)) {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        Ok(())
    }

    async fn read_capture_routes(&self, login: &Ref) -> PortalResult<CaptureRoutes> {
        let (value, _) = self.call("read_capture_routes", json!({ "login": login }), &[])?;
        parse_reply(value)
    }

    async fn publish_input_service(&self, request: &PublishServiceRequest) -> PortalResult<()> {
        let mut args = json!({
            "context": request.context,
            "kind": request.kind,
            "endpoint": request.endpoint,
            "previous_generation": request.previous_generation,
        });
        if let Some(portal_generation) = &request.portal_generation {
            args["portal_generation"] = json!(portal_generation);
        }
        if let Some(backend_generation) = &request.backend_generation {
            args["backend_generation"] = json!(backend_generation);
        }
        if let Some(backend_role_instance) = &request.backend_role_instance {
            args["backend_role_instance"] = json!(backend_role_instance);
        }
        let (value, _) = self.call("publish_input_service", args, &[])?;
        let _: Value = parse_reply(value)?;
        Ok(())
    }
}

async fn verify_peer(
    authority: &Arc<dyn Authority>,
    client: &PeerClient,
    context: &Context,
    role: &str,
    endpoint_generation: &Id,
    route: &Route,
) -> PortalResult<()> {
    let initial = client
        .raw_conn()
        .initial_peer()
        .map_err(|_| PortalError::new(Reason::Unauthenticated))?;
    let pidfd = pidfd_for(initial.pid).map_err(|_| PortalError::new(Reason::Unauthenticated))?;
    let checked = authority
        .check_portal_peer(context, role, Some(endpoint_generation), Some(route), pidfd)
        .await?;
    if checked.context != *context
        || checked.role != role
        || checked.endpoint_generation != *endpoint_generation
    {
        return Err(PortalError::new(Reason::NotAuthorized));
    }
    Ok(())
}

async fn connect_verified(
    authority: &Arc<dyn Authority>,
    context: &Context,
    role: &str,
    endpoint: &Endpoint,
    route: &Route,
) -> PortalResult<PeerClient> {
    let client = PeerClient::connect_raw(&endpoint.socket_path)?;
    verify_peer(
        authority,
        &client,
        context,
        role,
        &endpoint.generation,
        route,
    )
    .await?;
    client.negotiate()?;
    Ok(client)
}

pub struct UnixFrontend {
    pub authority: Arc<dyn Authority>,
}

#[async_trait]
impl FrontendAccess for UnixFrontend {
    async fn read_portal_origin(
        &self,
        route: &Route,
        interface: &str,
        dispatch_serial: u32,
    ) -> PortalResult<OriginObservation> {
        let expected = Interface::parse_any(interface)
            .ok_or_else(|| PortalError::new(Reason::InvalidArgument))?;
        let peers = self.authority.read_portal_peers(&route.context).await?;
        let frontend = peers
            .frontends
            .iter()
            .find(|frontend| {
                frontend.route == *route
                    && Interface::parse_any(&frontend.interface) == Some(expected)
            })
            .ok_or_else(|| PortalError::new(Reason::NotAuthorized))?;
        let client = connect_verified(
            &self.authority,
            &route.context,
            "frontend",
            &frontend.control,
            route,
        )
        .await?;
        let (value, fds) = client.call(
            "read_portal_origin",
            json!({ "route": route, "dispatch_serial": dispatch_serial }),
            &[],
        )?;
        if value.get("handle_kind").and_then(Value::as_str) != Some("origin_process") {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        let origin: FrontendOrigin = parse_reply(value)?;
        Ok(OriginObservation {
            origin,
            pidfd: optional_fds(fds),
        })
    }

    async fn bind_portal_video(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
    ) -> PortalResult<()> {
        let peers = self.authority.read_portal_peers(&route.context).await?;
        let frontend = peers
            .frontends
            .iter()
            .find(|frontend| frontend.route == *route)
            .ok_or_else(|| PortalError::new(Reason::NotAuthorized))?;
        let client = connect_verified(
            &self.authority,
            &route.context,
            "frontend",
            &frontend.control,
            route,
        )
        .await?;
        let (_, _) = client.call(
            "bind_portal_video",
            json!({ "effect": effect, "media": media }),
            &[],
        )?;
        Ok(())
    }
}

pub struct UnixHost {
    pub authority: Arc<dyn Authority>,
}

impl UnixHost {
    async fn connect(&self, route: &Route) -> PortalResult<PeerClient> {
        let peers = self.authority.read_portal_peers(&route.context).await?;
        let host = peers
            .host
            .available()
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        connect_verified(
            &self.authority,
            &route.context,
            "domain_host",
            &host.control,
            route,
        )
        .await
    }

    async fn context_route(&self, context: &Context) -> PortalResult<Route> {
        let peers = self.authority.read_portal_peers(context).await?;
        peers
            .frontends
            .first()
            .map(|frontend| frontend.route.clone())
            .ok_or_else(|| PortalError::new(Reason::NotReady))
    }
}

#[async_trait]
impl crate::world::HostAccess for UnixHost {
    async fn check_portal_parent(
        &self,
        route: &Route,
        origin: &Id,
        parent_window: &str,
    ) -> PortalResult<Option<WindowKey>> {
        let client = self.connect(route).await?;
        let (value, _) = client.call(
            "check_portal_parent",
            json!({ "origin": origin, "parent_window": parent_window }),
            &[],
        )?;
        #[derive(serde::Deserialize)]
        struct Reply {
            parent: Option<WindowKey>,
        }
        let reply: Reply = parse_reply(value)?;
        Ok(reply.parent)
    }

    async fn read_portal_sources(
        &self,
        route: &Route,
        origin: &Id,
        kind: SourceKind,
    ) -> PortalResult<SourceList> {
        let client = self.connect(route).await?;
        let (value, _) = client.call(
            "read_portal_sources",
            json!({ "origin": origin, "kind": kind }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn start_portal_capture(
        &self,
        route: &Route,
        request: &StartCaptureRequest,
    ) -> PortalResult<CaptureStarted> {
        let client = self.connect(route).await?;
        let (value, _) = client.call(
            "start_portal_capture",
            json!({
                "effect": request.effect,
                "origin": request.origin,
                "kind": request.kind,
                "consent": request.consent,
                "revision": request.revision,
                "items": request.items,
                "windows": request.windows,
                "expires_at_ns": request.expires_at_ns,
            }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn take_portal_still(
        &self,
        route: &Route,
        effect: &EffectKey,
        capture: &Id,
    ) -> PortalResult<OwnedFd> {
        let client = self.connect(route).await?;
        let (value, fds) = client.call(
            "take_portal_still",
            json!({ "effect": effect, "capture": capture }),
            &[],
        )?;
        if value.get("handle_kind").and_then(Value::as_str) != Some("portal_still") {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        optional_fds(fds).ok_or_else(|| PortalError::new(Reason::NotAuthorized))
    }

    async fn stop_portal_capture(
        &self,
        route: &Route,
        effect: &EffectKey,
        capture: &Id,
    ) -> PortalResult<()> {
        let client = self.connect(route).await?;
        let (value, _) = client.call(
            "stop_portal_capture",
            json!({ "effect": effect, "capture": capture }),
            &[],
        )?;
        let _: Value = parse_reply(value)?;
        Ok(())
    }

    async fn read_portal_capture(
        &self,
        route: &Route,
        effect: &EffectKey,
        capture: &Id,
    ) -> PortalResult<CaptureReadback> {
        let client = self.connect(route).await?;
        let (value, _) = client.call(
            "read_portal_capture",
            json!({ "effect": effect, "capture": capture }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn read_portal_panel(
        &self,
        context: &Context,
        request: &ReadPanelRequest,
    ) -> PortalResult<PanelReadback> {
        let route = self.context_route(context).await?;
        let client = self.connect(&route).await?;
        let (value, _) = client.call(
            "read_portal_panel",
            json!({
                "context": request.context,
                "output": request.output,
                "host": request.host,
                "shell_role_instance": request.shell_role_instance,
            }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn subscribe_portal_panel(
        &self,
        context: &Context,
        cursor: &Id,
    ) -> PortalResult<PanelReadback> {
        let route = self.context_route(context).await?;
        let client = self.connect(&route).await?;
        let (value, _) = client.call("subscribe_portal_panel", json!({ "cursor": cursor }), &[])?;
        parse_reply(value)
    }

    async fn read_portal_input_target(
        &self,
        route: &Route,
        effect: &EffectKey,
        source: &Id,
    ) -> PortalResult<InputReadback> {
        let client = self.connect(route).await?;
        let (value, _) = client.call(
            "read_portal_input",
            json!({ "effect": effect, "source": source }),
            &[],
        )?;
        parse_reply(value)
    }
}

pub struct UnixMedia {
    pub authority: Arc<dyn Authority>,
}

impl UnixMedia {
    async fn connect(&self, route: &Route) -> PortalResult<PeerClient> {
        let peers = self.authority.read_portal_peers(&route.context).await?;
        let media = peers
            .media
            .available()
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        connect_verified(&self.authority, &route.context, "media", media, route).await
    }
}

#[async_trait]
impl MediaAccess for UnixMedia {
    async fn prepare_portal_video(
        &self,
        route: &Route,
        effect: &EffectKey,
        origin: &Id,
        capture: &Id,
    ) -> PortalResult<PreparedVideo> {
        let client = self.connect(route).await?;
        let (value, _) = client.call(
            "prepare_portal_video",
            json!({ "effect": effect, "origin": origin, "capture": capture }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn issue_portal_remote(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
        open_id: &Id,
    ) -> PortalResult<IssuedConnection> {
        let client = self.connect(route).await?;
        let (value, fds) = client.call(
            "issue_portal_remote",
            json!({ "effect": effect, "media": media, "open_id": open_id }),
            &[],
        )?;
        let issued_media: Id = value
            .get("media")
            .cloned()
            .ok_or_else(|| PortalError::new(Reason::NotAuthorized))
            .and_then(parse_reply)?;
        let handle_kind = value
            .get("handle_kind")
            .and_then(Value::as_str)
            .ok_or_else(|| PortalError::new(Reason::NotAuthorized))?
            .to_string();
        let issued_open: Id = value
            .get("open_id")
            .cloned()
            .ok_or_else(|| PortalError::new(Reason::NotAuthorized))
            .and_then(parse_reply)?;
        if &issued_open != open_id || handle_kind != "portal_video_connection" {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        let fd = optional_fds(fds).ok_or_else(|| PortalError::new(Reason::NotAuthorized))?;
        Ok(IssuedConnection {
            media: issued_media,
            open_id: open_id.clone(),
            handle_kind,
            fd,
        })
    }

    async fn read_portal_remote(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
        open_id: &Id,
    ) -> PortalResult<RemoteConnection> {
        let client = self.connect(route).await?;
        let (value, _) = client.call(
            "read_portal_remote",
            json!({ "effect": effect, "media": media, "open_id": open_id }),
            &[],
        )?;
        parse_reply(value)
    }

    async fn close_portal_remote(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
        open_id: &Id,
    ) -> PortalResult<()> {
        let client = self.connect(route).await?;
        let (value, _) = client.call(
            "close_portal_remote",
            json!({ "effect": effect, "media": media, "open_id": open_id }),
            &[],
        )?;
        let _: Value = parse_reply(value)?;
        Ok(())
    }

    async fn enable_portal_video(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
        source: Option<&Id>,
    ) -> PortalResult<()> {
        let client = self.connect(route).await?;
        let mut args = json!({ "effect": effect, "media": media });
        if let Some(source) = source {
            args["source"] = json!(source);
        }
        let (value, _) = client.call("enable_portal_video", args, &[])?;
        let _: Value = parse_reply(value)?;
        Ok(())
    }

    async fn stop_portal_video(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
    ) -> PortalResult<()> {
        let client = self.connect(route).await?;
        let (value, _) = client.call(
            "stop_portal_video",
            json!({ "effect": effect, "media": media }),
            &[],
        )?;
        let _: Value = parse_reply(value)?;
        Ok(())
    }

    async fn read_portal_video(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
    ) -> PortalResult<VideoReadback> {
        let client = self.connect(route).await?;
        let (value, _) = client.call(
            "read_portal_video",
            json!({ "effect": effect, "media": media }),
            &[],
        )?;
        parse_reply(value)
    }
}

pub struct ProductionBackend {
    pub backend: Arc<PortalBackend>,
    pub authority: Arc<dyn Authority>,
}

pub fn production_world(authority_socket: &str) -> PortalResult<ProductionBackend> {
    let authority: Arc<dyn Authority> = SeatloomAuthority::connect(authority_socket)?;
    let frontend = Arc::new(UnixFrontend {
        authority: authority.clone(),
    });
    let host = Arc::new(UnixHost {
        authority: authority.clone(),
    });
    let media = Arc::new(UnixMedia {
        authority: authority.clone(),
    });
    let world = crate::screenshot::production_world(authority.clone(), frontend, host, media);
    Ok(ProductionBackend {
        backend: PortalBackend::new(world),
        authority,
    })
}

/// Lists every context this backend role is currently allowed to serve.
pub async fn current_contexts(authority: &Arc<dyn Authority>) -> PortalResult<Vec<Context>> {
    Ok(authority.read_portal_self().await?.contexts)
}

pub fn source_kind_variants() -> [SourceKind; 3] {
    [
        SourceKind::Screenshot,
        SourceKind::Screencast,
        SourceKind::Input,
    ]
}

pub fn endpoint_availability(endpoint: Endpoint) -> Availability<Endpoint> {
    Availability::Bound { value: endpoint }
}
