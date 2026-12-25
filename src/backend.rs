//! Portal backend core: origin/parent binding, request gates, sessions,
//! effect lifecycle, and the private dispatch surface.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Mutex, Notify};

use crate::private::{PeerLink, PrivateEndpointKind, PrivateHandler};
use crate::protocol::{
    validate_dbus_path, validate_label, validate_parent_window, validate_unique_name, Availability,
    CloseKind, CloseProof, Context, Counter, EffectKey, EffectKind, Endpoint, Id, PortalError,
    PortalResult, PromptChoice, PromptKind, PromptState, Reason, RequestKey, Route, WindowKey,
};
use crate::shares::{IndicatorBinding, ShareProjection};
use crate::world::{
    CheckedOrigin, EffectFacts, FrontendOrigin, OriginObservation, PromptNavigate,
    PublishServiceRequest, RecordingFacts, ServiceKind, World,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interface {
    FileChooser,
    Screenshot,
    ScreenCast,
    RemoteDesktop,
}

impl Interface {
    pub fn short(self) -> &'static str {
        match self {
            Interface::FileChooser => "file_chooser",
            Interface::Screenshot => "screenshot",
            Interface::ScreenCast => "screencast",
            Interface::RemoteDesktop => "remote_desktop",
        }
    }

    pub fn parse_any(text: &str) -> Option<Self> {
        match text {
            "file_chooser" | "org.freedesktop.portal.FileChooser" => Some(Interface::FileChooser),
            "screenshot" | "org.freedesktop.portal.Screenshot" => Some(Interface::Screenshot),
            "screencast" | "org.freedesktop.portal.ScreenCast" => Some(Interface::ScreenCast),
            "remote_desktop" | "org.freedesktop.portal.RemoteDesktop" => {
                Some(Interface::RemoteDesktop)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StandardCall {
    pub interface: Interface,
    pub method: String,
    pub dispatch_serial: u32,
    pub sender: String,
    pub app_id: String,
    pub handle: String,
    pub session: Option<String>,
    pub parent_window: Option<String>,
    pub options: Value,
    pub input_event: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ResultValue {
    Text(String),
    Bool(bool),
    U32(u32),
    TextArray(Vec<String>),
    ChoicePairs(Vec<(String, String)>),
    Streams(Vec<StreamOut>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamOut {
    pub node: u32,
    pub source_type: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StandardResults {
    pub values: BTreeMap<String, ResultValue>,
}

impl StandardResults {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(mut self, key: &str, value: impl Into<String>) -> Self {
        self.values
            .insert(key.to_string(), ResultValue::Text(value.into()));
        self
    }

    pub fn boolean(mut self, key: &str, value: bool) -> Self {
        self.values
            .insert(key.to_string(), ResultValue::Bool(value));
        self
    }

    pub fn u32(mut self, key: &str, value: u32) -> Self {
        self.values.insert(key.to_string(), ResultValue::U32(value));
        self
    }

    pub fn text_array(mut self, key: &str, value: Vec<String>) -> Self {
        self.values
            .insert(key.to_string(), ResultValue::TextArray(value));
        self
    }

    pub fn choice_pairs(mut self, key: &str, value: Vec<(String, String)>) -> Self {
        self.values
            .insert(key.to_string(), ResultValue::ChoicePairs(value));
        self
    }

    pub fn streams(mut self, key: &str, value: Vec<StreamOut>) -> Self {
        self.values
            .insert(key.to_string(), ResultValue::Streams(value));
        self
    }
}

#[derive(Debug)]
pub enum StandardOutcome {
    Response { code: u32, results: StandardResults },
    Closed,
    Fd(std::os::fd::OwnedFd),
}

impl StandardOutcome {
    pub fn ok(results: StandardResults) -> Self {
        StandardOutcome::Response { code: 0, results }
    }

    pub fn cancelled() -> Self {
        StandardOutcome::Response {
            code: 1,
            results: StandardResults::new(),
        }
    }

    pub fn failed() -> Self {
        StandardOutcome::Response {
            code: 2,
            results: StandardResults::new(),
        }
    }

    pub fn failed_from(_error: PortalError) -> Self {
        // Standard errors do not include private references or evidence.
        StandardOutcome::failed()
    }
}

#[derive(Debug)]
pub struct RequestGate {
    closed: AtomicBool,
    notify: Notify,
}

impl RequestGate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            closed: AtomicBool::new(false),
            notify: Notify::new(),
        })
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub async fn wait_closed(&self) {
        loop {
            if self.is_closed() {
                return;
            }
            let notified = self.notify.notified();
            if self.is_closed() {
                return;
            }
            notified.await;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectClass {
    LocalRecording,
    AppShare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifecycle {
    Prepared,
    Active,
    Closing,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryResult {
    Sent,
    Aborted,
}

#[derive(Debug, Clone)]
pub struct InputGrant {
    pub source: Id,
    pub devices: u32,
    pub lease_generation: Id,
    pub window: WindowKey,
    pub media: Id,
    pub expires_at_ns: u64,
}

#[derive(Debug, Clone)]
pub struct OpenDelivery {
    pub media: Id,
    pub result: Option<DeliveryResult>,
    pub stream_ids: Vec<u32>,
    pub remote_cookie: Option<Counter>,
    pub expires_at_ns: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct EffectRecord {
    pub effect: EffectKey,
    pub origin: Id,
    pub context: Context,
    pub request_route: Route,
    pub capture_route: Route,
    pub session: Option<String>,
    pub app_label: String,
    pub capture: Option<Id>,
    pub media: Option<Id>,
    pub class: EffectClass,
    pub recording: Option<RecordingFacts>,
    pub streams: Vec<crate::world::StreamNode>,
    pub windows: Vec<WindowKey>,
    pub view_only: bool,
    pub input_required: bool,
    pub input: Option<InputGrant>,
    pub share: Option<Id>,
    pub lifecycle: Lifecycle,
    pub host_generation: Option<Id>,
    pub media_generation: Option<Id>,
    pub capture_proof: Option<CloseProof>,
    pub media_proof: Option<CloseProof>,
    pub input_gate_proof: Option<CloseProof>,
    pub input_target_proof: Option<CloseProof>,
    pub first_frame: Option<Counter>,
    pub layout_revision: Option<Counter>,
    pub expires_at_ns: u64,
    pub opens: HashMap<Id, OpenDelivery>,
    pub sent_open: Option<Id>,
    pub eis_issued: bool,
    pub revoked: bool,
}

impl EffectRecord {
    pub fn proofs_complete(&self) -> bool {
        let capture = self.capture_proof.is_some();
        let media = self.media_proof.is_some();
        let input = if self.input_required {
            self.input_gate_proof.is_some() && self.input_target_proof.is_some()
        } else {
            true
        };
        capture && media && input
    }

    pub fn is_local_recording(&self) -> bool {
        self.class == EffectClass::LocalRecording
    }
}

#[derive(Debug, Clone)]
pub struct ScreencastSelection {
    pub types: u32,
    pub multiple: bool,
    pub cursor_mode: u32,
    pub persist_mode: u32,
}

#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub handle: String,
    pub kind: Interface,
    pub app_id: String,
    pub context: Context,
    pub routes: HashMap<Interface, Route>,
    pub owner_sender: String,
    pub closed: bool,
    pub selection: Option<ScreencastSelection>,
    pub device_intent: Option<u32>,
    pub active_effect: Option<Id>,
}

#[derive(Debug, Default)]
pub struct BackendState {
    pub sessions: HashMap<String, SessionRecord>,
    pub effects: HashMap<Id, EffectRecord>,
    pub requests: HashMap<String, Arc<RequestGate>>,
    pub shares: ShareProjection,
    pub indicators: HashMap<Id, IndicatorBinding>,
    pub published_recording_backends: HashMap<Context, Id>,
    pub private_connections: HashMap<Id, Vec<tokio::sync::mpsc::UnboundedSender<Value>>>,
}

pub struct PortalBackend {
    pub(crate) world: Arc<World>,
    pub(crate) state: Mutex<BackendState>,
}

impl PortalBackend {
    pub fn new(world: Arc<World>) -> Arc<Self> {
        Arc::new(Self {
            world,
            state: Mutex::new(BackendState::default()),
        })
    }

    pub async fn register_request(&self, handle: &str, gate: Arc<RequestGate>) -> bool {
        let mut state = self.state.lock().await;
        if state.requests.contains_key(handle) {
            return false;
        }
        state.requests.insert(handle.to_string(), gate);
        true
    }

    pub async fn unregister_request(&self, handle: &str) {
        self.state.lock().await.requests.remove(handle);
    }

    pub async fn close_request(&self, handle: &str) -> bool {
        let gate = self.state.lock().await.requests.get(handle).cloned();
        if let Some(gate) = gate {
            gate.close();
            true
        } else {
            false
        }
    }

    pub async fn close_session(&self, session_handle: &str) -> PortalResult<()> {
        let (effect_grant, session_routes) = {
            let mut state = self.state.lock().await;
            let Some(session) = state.sessions.get_mut(session_handle) else {
                return Err(PortalError::new(Reason::NotAvailable));
            };
            session.closed = true;
            (
                session.active_effect.clone(),
                session
                    .routes
                    .values()
                    .next()
                    .cloned()
                    .map(|route| route.context),
            )
        };
        if let Some(grant) = effect_grant {
            self.seal_effect(&grant).await?;
            self.refresh_effect(&grant).await;
        }
        if let Some(context) = session_routes {
            self.publish_share_update(&context).await;
        }
        Ok(())
    }

    /// Publishes the backend-owned recording close-readback listener against
    /// the current ScreenCast route for a context (C-221/C-35).
    pub async fn publish_recording_backend(
        &self,
        context: &Context,
        endpoint: Endpoint,
    ) -> PortalResult<Id> {
        endpoint.validate()?;
        let self_info = self.world.authority.read_portal_self().await?;
        if !self_info.contexts.contains(context) {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        let routes = self
            .world
            .authority
            .read_capture_routes(&self_info.login)
            .await?;
        let route = routes
            .record
            .routes
            .iter()
            .find(|route| &route.context == context)
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        let screencast = route
            .screencast
            .available()
            .ok_or_else(|| PortalError::new(Reason::NotReady))?;
        let previous = self
            .state
            .lock()
            .await
            .published_recording_backends
            .get(context)
            .cloned();
        self.world
            .authority
            .publish_input_service(&PublishServiceRequest {
                context: context.clone(),
                kind: ServiceKind::RecordingBackend,
                endpoint: Availability::Bound {
                    value: endpoint.clone(),
                },
                previous_generation: previous,
                portal_generation: Some(screencast.generation.clone()),
                backend_generation: None,
                backend_role_instance: None,
            })
            .await?;
        self.state
            .lock()
            .await
            .published_recording_backends
            .insert(context.clone(), endpoint.generation.clone());
        Ok(screencast.generation.clone())
    }

    pub(crate) async fn bind_call(&self, call: &StandardCall) -> PortalResult<BoundCall> {
        if call.dispatch_serial == 0 {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "dispatch serial must be non-zero",
            ));
        }
        validate_unique_name(&call.sender)?;
        validate_dbus_path(&call.handle)?;
        if let Some(session) = &call.session {
            validate_dbus_path(session)?;
        }
        if let Some(parent) = &call.parent_window {
            validate_parent_window(parent)?;
        }

        let self_info = self.world.authority.read_portal_self().await?;
        if self_info.contexts.is_empty() {
            return Err(PortalError::with_detail(
                Reason::NotReady,
                "verified login has no approved attachment",
            ));
        }
        let now_ns = self.world.now_ns();
        let mut observations: Vec<(Route, Context, OriginObservation)> = Vec::new();
        let mut last_error: Option<PortalError> = None;
        for context in &self_info.contexts {
            let peers = match self.world.authority.read_portal_peers(context).await {
                Ok(peers) => peers,
                Err(error) => {
                    last_error = Some(error);
                    continue;
                }
            };
            for frontend in peers.frontends {
                let Some(iface) = Interface::parse_any(&frontend.interface) else {
                    continue;
                };
                if iface != call.interface {
                    continue;
                }
                if frontend.route.context != *context {
                    continue;
                }
                if frontend.route.frontend != call.sender {
                    continue;
                }
                if frontend.route.validate().is_err() {
                    continue;
                }
                match self
                    .world
                    .frontend
                    .read_portal_origin(
                        &frontend.route,
                        call.interface.short(),
                        call.dispatch_serial,
                    )
                    .await
                {
                    Ok(observation) => {
                        if observation_matches(&observation.origin, &frontend.route, call, now_ns) {
                            observations.push((frontend.route, context.clone(), observation));
                        }
                    }
                    Err(error) => last_error = Some(error),
                }
            }
        }
        if observations.len() > 1 {
            return Err(PortalError::with_detail(
                Reason::Unauthenticated,
                "more than one route claimed the original call",
            ));
        }
        let (route, context, observation) = observations.pop().ok_or_else(|| {
            last_error.unwrap_or_else(|| {
                PortalError::with_detail(
                    Reason::Unauthenticated,
                    "no verified frontend route for the call",
                )
            })
        })?;
        let bound = self
            .world
            .authority
            .bind_portal_origin(
                &observation.origin.request,
                call.interface.short(),
                observation.pidfd,
            )
            .await?;
        if bound.context != context {
            return Err(PortalError::with_detail(
                Reason::Unauthenticated,
                "origin binding is for another attachment",
            ));
        }
        let checked = self
            .world
            .authority
            .check_portal_origin(&bound.origin)
            .await?;
        validate_checked_origin(
            &checked,
            &observation.origin.request,
            call.interface,
            now_ns,
        )?;

        let parent = if let Some(raw_parent) = &call.parent_window {
            let parent = self
                .world
                .host
                .check_portal_parent(&route, &bound.origin, raw_parent)
                .await?;
            match (raw_parent.is_empty(), parent) {
                (true, None) => None,
                (false, Some(window)) => {
                    window.validate()?;
                    Some(window)
                }
                _ => {
                    return Err(PortalError::with_detail(
                        Reason::Unauthenticated,
                        "parent window does not match the bound request",
                    ))
                }
            }
        } else {
            None
        };

        Ok(BoundCall {
            origin: bound.origin,
            context,
            route,
            interface: call.interface,
            request: observation.origin.request,
            app_label: observation.origin.app_label,
            parent,
            parent_raw: call.parent_window.clone().unwrap_or_default(),
            expires_at_ns: observation.origin.expires_at_ns.get(),
            recording: observation.origin.recording,
        })
    }

    pub(crate) async fn recheck_origin(&self, bound: &BoundCall) -> PortalResult<()> {
        let checked = self
            .world
            .authority
            .check_portal_origin(&bound.origin)
            .await?;
        validate_checked_origin(
            &checked,
            &bound.request,
            bound.interface,
            self.world.now_ns(),
        )?;
        if checked.request != bound.request
            || checked.context != bound.context
            || checked.expires_at_ns.get() <= self.world.now_ns()
        {
            return Err(PortalError::new(Reason::RequestExpired));
        }
        Ok(())
    }

    pub(crate) async fn recheck_parent(&self, bound: &BoundCall) -> PortalResult<()> {
        let parent = self
            .world
            .host
            .check_portal_parent(&bound.route, &bound.origin, &bound.parent_raw)
            .await?;
        match (&bound.parent, parent) {
            (None, None) => Ok(()),
            (Some(expected), Some(actual)) if expected == &actual => Ok(()),
            _ => Err(PortalError::with_detail(
                Reason::NotAvailable,
                "parent window no longer matches",
            )),
        }
    }

    pub(crate) async fn bind_effect(
        &self,
        bound: &BoundCall,
        kind: EffectKind,
    ) -> PortalResult<(EffectKey, EffectFacts)> {
        let effect = EffectKey {
            request: bound.request.clone(),
            grant: Id::new_random(),
        };
        effect.validate()?;
        self.world
            .authority
            .bind_portal_effect(&effect, &bound.origin, kind)
            .await?;
        let facts = self
            .world
            .authority
            .check_portal_effect(&effect, &bound.origin)
            .await?;
        if facts.context != bound.context || facts.expires_at_ns.get() <= self.world.now_ns() {
            return Err(PortalError::with_detail(
                Reason::NotAuthorized,
                "effect binding did not stay on the original attachment",
            ));
        }
        if kind == EffectKind::Video && facts.media_generation.is_none() {
            return Err(PortalError::with_detail(
                Reason::NotReady,
                "route has no unique media association",
            ));
        }
        Ok((effect, facts))
    }

    pub(crate) async fn run_prompt(
        &self,
        gate: &Arc<RequestGate>,
        origin: &Id,
        kind: PromptKind,
        initial_choices: Vec<PromptChoice>,
        navigator: Option<&dyn PromptNavigator>,
    ) -> PromptOutcome {
        if gate.is_closed() {
            return PromptOutcome::Closed;
        }
        if let Err(error) = crate::protocol::validate_choices(kind, &initial_choices) {
            return PromptOutcome::Failed(error);
        }
        let opened = match self
            .world
            .authority
            .open_portal_prompt(origin, kind, &Counter::new(1), &initial_choices)
            .await
        {
            Ok(opened) => opened,
            Err(error) => return PromptOutcome::Failed(error),
        };
        let prompt = opened.prompt;
        let prompt_deadline = opened.expires_at_ns.get();
        let mut choices = initial_choices;
        let mut revision = 1u64;
        let mut handled_navigation = 0u64;
        let poll = if self.world.prompt_poll.is_zero() {
            Duration::from_millis(1)
        } else {
            self.world.prompt_poll
        };
        loop {
            if gate.is_closed() {
                self.cancel_prompt(&prompt).await;
                return PromptOutcome::Closed;
            }
            if self.world.now_ns() >= prompt_deadline {
                self.cancel_prompt(&prompt).await;
                return PromptOutcome::Failed(PortalError::new(Reason::RequestExpired));
            }
            let reading = match self.world.authority.read_portal_prompt(&prompt).await {
                Ok(reading) => reading,
                Err(error) => {
                    self.cancel_prompt(&prompt).await;
                    return PromptOutcome::Failed(error);
                }
            };
            if reading.prompt != prompt {
                self.cancel_prompt(&prompt).await;
                return PromptOutcome::Failed(PortalError::new(Reason::NotAuthorized));
            }
            match reading.state {
                PromptState::Preparing | PromptState::Presented => {
                    if let Some(navigation) = &reading.navigate {
                        if navigation.revision.get() == revision && handled_navigation != revision {
                            handled_navigation = revision;
                            if let Some(navigator) = navigator {
                                match navigator.on_navigate(navigation, revision).await {
                                    Ok(Some(new_choices)) => {
                                        if let Err(error) =
                                            crate::protocol::validate_choices(kind, &new_choices)
                                        {
                                            self.cancel_prompt(&prompt).await;
                                            return PromptOutcome::Failed(error);
                                        }
                                        let next_revision = revision + 1;
                                        if let Err(error) = self
                                            .world
                                            .authority
                                            .set_portal_choices(
                                                &prompt,
                                                &Counter::new(next_revision),
                                                &new_choices,
                                            )
                                            .await
                                        {
                                            self.cancel_prompt(&prompt).await;
                                            return PromptOutcome::Failed(error);
                                        }
                                        choices = new_choices;
                                        revision = next_revision;
                                    }
                                    Ok(None) => {}
                                    Err(error) => {
                                        self.cancel_prompt(&prompt).await;
                                        return PromptOutcome::Failed(error);
                                    }
                                }
                            }
                        }
                    }
                    tokio::select! {
                        biased;
                        _ = gate.wait_closed() => {
                            self.cancel_prompt(&prompt).await;
                            return PromptOutcome::Closed;
                        }
                        _ = tokio::time::sleep(poll) => {}
                    }
                }
                PromptState::Confirmed => {
                    let Some(consent) = reading.consent else {
                        return PromptOutcome::Failed(PortalError::with_detail(
                            Reason::InvalidArgument,
                            "confirmed prompt without consent",
                        ));
                    };
                    if consent.items.is_empty()
                        || consent.revision.get() != revision
                        || consent.expires_at_ns.get() <= self.world.now_ns()
                    {
                        return PromptOutcome::Failed(PortalError::with_detail(
                            Reason::InvalidArgument,
                            "consent is empty, stale, or expired",
                        ));
                    }
                    let known: std::collections::HashSet<&Id> =
                        choices.iter().map(|choice| &choice.item).collect();
                    if consent.items.iter().any(|item| !known.contains(item)) {
                        return PromptOutcome::Failed(PortalError::with_detail(
                            Reason::NotAuthorized,
                            "consent names an item that was not offered",
                        ));
                    }
                    return PromptOutcome::Confirmed {
                        consent,
                        choices,
                        deadline_ns: prompt_deadline,
                    };
                }
                PromptState::Cancelled => return PromptOutcome::Cancelled,
                PromptState::Invalidated => {
                    return PromptOutcome::Failed(PortalError::new(
                        reading.reason.unwrap_or(Reason::NotAvailable),
                    ))
                }
            }
        }
    }

    async fn cancel_prompt(&self, prompt: &Id) {
        let _ = self.world.authority.cancel_portal_prompt(prompt).await;
    }

    pub(crate) async fn seal_effect(&self, grant: &Id) -> PortalResult<()> {
        let record = {
            let mut state = self.state.lock().await;
            let Some(record) = state.effects.get_mut(grant) else {
                return Err(PortalError::new(Reason::NotAvailable));
            };
            if record.revoked {
                return Ok(());
            }
            record.revoked = true;
            if record.lifecycle != Lifecycle::Closed {
                record.lifecycle = Lifecycle::Closing;
            }
            let snapshot = record.clone();
            if let Some(share) = snapshot.share.clone() {
                let _ = state.shares.seal(&share);
            }
            snapshot
        };
        let effect = &record.effect;
        if let Some(capture) = &record.capture {
            let _ = self
                .world
                .host
                .stop_portal_capture(&record.request_route, effect, capture)
                .await;
        }
        if let Some(media) = &record.media {
            let _ = self
                .world
                .media
                .stop_portal_video(&record.request_route, effect, media)
                .await;
        }
        if let Some(input) = &record.input {
            let _ = self
                .world
                .authority
                .stop_portal_input(effect, &input.source)
                .await;
        }
        Ok(())
    }

    /// Reads every actual writer's terminal evidence and only reports
    /// `closed` when all required proofs belong to the original effect.
    pub(crate) async fn refresh_effect(&self, grant: &Id) {
        let Some(record) = self.state.lock().await.effects.get(grant).cloned() else {
            return;
        };
        let effect = &record.effect;
        let mut capture_proof = record.capture_proof.clone();
        let mut media_proof = record.media_proof.clone();
        let mut input_gate_proof = record.input_gate_proof.clone();
        let mut input_target_proof = record.input_target_proof.clone();
        let mut first_frame = record.first_frame;
        let mut layout_revision = record.layout_revision;
        let mut lifecycle = record.lifecycle;
        let mut input_gate_active = false;
        let mut input_target_active = false;

        if let Some(capture) = &record.capture {
            if let Ok(readback) = self
                .world
                .host
                .read_portal_capture(&record.request_route, effect, capture)
                .await
            {
                let expected = record.host_generation.as_ref();
                if let Some(proof) = readback.proof {
                    if proof
                        .validate_for(effect, CloseKind::Capture, capture, expected)
                        .is_ok()
                    {
                        capture_proof = Some(proof);
                    }
                }
                if readback.state == crate::world::ResourceState::Closing
                    && lifecycle != Lifecycle::Closed
                {
                    lifecycle = Lifecycle::Closing;
                }
            }
        }
        if let Some(media) = &record.media {
            if let Ok(readback) = self
                .world
                .media
                .read_portal_video(&record.request_route, effect, media)
                .await
            {
                let expected = record.media_generation.as_ref();
                if let Some(proof) = readback.proof {
                    if proof
                        .validate_for(effect, CloseKind::Media, media, expected)
                        .is_ok()
                    {
                        media_proof = Some(proof);
                    }
                }
                if let Some(frame) = readback.first_frame {
                    if frame.get() > 0 {
                        first_frame = Some(frame);
                    }
                }
                if let Some(revision) = readback.layout_revision {
                    layout_revision = Some(revision);
                }
                if readback.state == crate::world::ResourceState::Closing
                    && lifecycle != Lifecycle::Closed
                {
                    lifecycle = Lifecycle::Closing;
                }
                if readback.state == crate::world::ResourceState::Active && !record.revoked {
                    lifecycle = Lifecycle::Active;
                }
            }
        }
        if let Some(input) = &record.input {
            if let Ok(gate) = self
                .world
                .authority
                .read_portal_input_gate(effect, &input.source)
                .await
            {
                if gate.state == crate::world::ResourceState::Active {
                    input_gate_active = true;
                }
                if let Some(proof) = gate.proof {
                    if proof
                        .validate_for(
                            effect,
                            CloseKind::InputGate,
                            &input.source,
                            Some(&input.lease_generation),
                        )
                        .is_ok()
                    {
                        input_gate_proof = Some(proof);
                    }
                }
            }
            if let Ok(target) = self
                .world
                .host
                .read_portal_input_target(&record.request_route, effect, &input.source)
                .await
            {
                if target.state == crate::world::ResourceState::Active {
                    input_target_active = true;
                }
                if let Some(proof) = target.proof {
                    if proof
                        .validate_for(
                            effect,
                            CloseKind::InputTarget,
                            &input.source,
                            record.host_generation.as_ref(),
                        )
                        .is_ok()
                    {
                        input_target_proof = Some(proof);
                    }
                }
            }
        }

        let mut state = self.state.lock().await;
        let Some(stored) = state.effects.get_mut(grant) else {
            return;
        };
        stored.capture_proof = capture_proof;
        stored.media_proof = media_proof;
        stored.input_gate_proof = input_gate_proof;
        stored.input_target_proof = input_target_proof;
        stored.first_frame = first_frame;
        stored.layout_revision = layout_revision;
        if stored.proofs_complete() {
            stored.lifecycle = Lifecycle::Closed;
        } else {
            stored.lifecycle = lifecycle;
        }
        let record = stored.clone();
        let now_ns = self.world.now_ns();
        let share = record.share.clone();
        let mut context_to_publish = None;
        if let Some(share) = share {
            if record.proofs_complete() {
                let _ = state.shares.close(&share, now_ns);
                context_to_publish = Some(record.context.clone());
            } else if record.revoked || record.lifecycle == Lifecycle::Closing {
                let _ = state.shares.seal(&share);
                context_to_publish = Some(record.context.clone());
            } else if !record.revoked {
                let controlling = record.input_required;
                let input_active = input_gate_active && input_target_active;
                let can_expose = first_frame.map(|frame| frame.get() > 0).unwrap_or(false)
                    && if controlling {
                        input_active
                    } else {
                        record.view_only
                    };
                if can_expose {
                    let _ = state.shares.expose(&share, controlling);
                    context_to_publish = Some(record.context.clone());
                }
            }
        }
        if let Some(context) = context_to_publish {
            let _ = now_ns;
            // Publishing is done by the caller after releasing the lock.
            drop(state);
            self.publish_share_update(&context).await;
        }
    }

    pub(crate) async fn publish_share_update(&self, context: &Context) {
        let now_ns = self.world.now_ns();
        let broken_connections = {
            let mut state = self.state.lock().await;
            let broken = state.shares.publish(context, now_ns);
            let mut connections: Vec<Id> = Vec::new();
            for cursor in broken {
                if let Some(subscriber) = state.shares.subscribers.get(&cursor) {
                    if !connections.contains(&subscriber.connection_id) {
                        connections.push(subscriber.connection_id.clone());
                    }
                }
                state.shares.subscribers.remove(&cursor);
            }
            state.indicators.retain(|_, binding| {
                !(&binding.context == context && connections.contains(&binding.connection_id))
            });
            connections
        };
        if !broken_connections.is_empty() {
            let remaining = {
                let state = self.state.lock().await;
                state
                    .indicators
                    .values()
                    .any(|binding| &binding.context == context && binding.valid)
            };
            if !remaining {
                self.seal_context_app_shares(context).await;
            }
        }
    }

    pub(crate) async fn seal_context_app_shares(&self, context: &Context) {
        let grants: Vec<Id> = {
            let state = self.state.lock().await;
            state
                .effects
                .values()
                .filter(|effect| {
                    &effect.context == context
                        && effect.class == EffectClass::AppShare
                        && !effect.revoked
                })
                .map(|effect| effect.effect.grant.clone())
                .collect()
        };
        for grant in grants {
            let _ = self.seal_effect(&grant).await;
        }
    }

    pub async fn record_share_effect(&self, record: &EffectRecord) -> Option<Id> {
        let mut state = self.state.lock().await;
        if record.class != EffectClass::AppShare {
            return None;
        }
        let share = state.shares.register_effect(
            &record.context,
            &record.effect.grant,
            &record.app_label,
            record.view_only,
            record.input_required,
        );
        if let Some(stored) = state.effects.get_mut(&record.effect.grant) {
            stored.share = Some(share.clone());
        }
        Some(share)
    }

    pub(crate) async fn has_active_indicator(&self, context: &Context) -> bool {
        let now_ns = self.world.now_ns();
        let state = self.state.lock().await;
        state.indicators.values().any(|binding| {
            binding.valid
                && &binding.context == context
                && binding.panel_cursor.is_some()
                && binding.layout_revision.get() > 0
                && now_ns > 0
        })
    }

    pub(crate) async fn refresh_context_effects(&self, context: &Context) {
        let grants: Vec<Id> = {
            let state = self.state.lock().await;
            state
                .effects
                .values()
                .filter(|effect| {
                    &effect.context == context && effect.class == EffectClass::AppShare
                })
                .map(|effect| effect.effect.grant.clone())
                .collect()
        };
        for grant in grants {
            self.refresh_effect(&grant).await;
        }
    }

    pub async fn handle_standard(
        &self,
        call: StandardCall,
        gate: Arc<RequestGate>,
    ) -> StandardOutcome {
        let interface = call.interface;
        let method = call.method.clone();
        match (interface, method.as_str()) {
            (Interface::FileChooser, "OpenFile") => self.open_file(call, gate).await,
            (Interface::FileChooser, "SaveFile") => self.save_file(call, gate).await,
            (Interface::FileChooser, "SaveFiles") => self.save_files(call, gate).await,
            (Interface::Screenshot, "Screenshot") => self.take_screenshot(call, gate).await,
            (Interface::Screenshot, "PickColor") => StandardOutcome::failed(),
            (Interface::ScreenCast, "CreateSession") => {
                self.create_session(call, gate, Interface::ScreenCast).await
            }
            (Interface::ScreenCast, "SelectSources") => self.select_sources(call, gate).await,
            (Interface::ScreenCast, "Start") => self.start_screencast(call, gate).await,
            (Interface::RemoteDesktop, "CreateSession") => {
                self.create_session(call, gate, Interface::RemoteDesktop)
                    .await
            }
            (Interface::RemoteDesktop, "SelectDevices") => self.select_devices(call, gate).await,
            (Interface::RemoteDesktop, "Start") => self.start_remote_desktop(call, gate).await,
            (Interface::RemoteDesktop, "ConnectToEIS") => self.connect_to_eis(call).await,
            (Interface::RemoteDesktop, method) if method.starts_with("Notify") => {
                self.notify_input(call, method).await
            }
            _ => StandardOutcome::failed(),
        }
    }

    pub(crate) async fn create_session(
        &self,
        call: StandardCall,
        gate: Arc<RequestGate>,
        kind: Interface,
    ) -> StandardOutcome {
        let _ = gate;
        let Some(session_handle) = call.session.clone() else {
            return StandardOutcome::failed();
        };
        let bound = match self.bind_call(&call).await {
            Ok(bound) => bound,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let mut routes = HashMap::new();
        routes.insert(kind, bound.route.clone());
        let session = SessionRecord {
            handle: session_handle.clone(),
            kind,
            app_id: call.app_id.clone(),
            context: bound.context.clone(),
            routes,
            owner_sender: bound.request.sender.clone(),
            closed: false,
            selection: None,
            device_intent: None,
            active_effect: None,
        };
        let mut state = self.state.lock().await;
        if state.sessions.contains_key(&session_handle) {
            return StandardOutcome::failed();
        }
        state.sessions.insert(session_handle, session);
        StandardOutcome::ok(StandardResults::new())
    }

    /// Resolves origin, parent and the original session ownership for a
    /// continuing session operation.
    pub(crate) async fn bind_session_call(
        &self,
        call: &StandardCall,
        allow_new_screencast_route_on_remote: bool,
    ) -> PortalResult<(BoundCall, SessionRecord)> {
        let Some(session_handle) = call.session.clone() else {
            return Err(PortalError::new(Reason::InvalidArgument));
        };
        let bound = self.bind_call(call).await?;
        let mut state = self.state.lock().await;
        let session = state
            .sessions
            .get(&session_handle)
            .cloned()
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        if session.closed {
            return Err(PortalError::new(Reason::Revoked));
        }
        if session.context != bound.context
            || session.owner_sender != bound.request.sender
            || session.app_id != call.app_id
        {
            return Err(PortalError::with_detail(
                Reason::NotAuthorized,
                "session belongs to another attachment or caller",
            ));
        }
        let existing = session.routes.get(&call.interface);
        if let Some(existing) = existing {
            if existing != &bound.route {
                return Err(PortalError::new(Reason::StaleGeneration));
            }
        } else if call.interface == Interface::ScreenCast
            && allow_new_screencast_route_on_remote
            && session.kind == Interface::RemoteDesktop
        {
            let remote_route = session
                .routes
                .get(&Interface::RemoteDesktop)
                .ok_or_else(|| PortalError::new(Reason::NotReady))?;
            if !remote_route.same_binding(&bound.route) {
                return Err(PortalError::new(Reason::NotAuthorized));
            }
            if let Some(stored) = state.sessions.get_mut(&session_handle) {
                stored
                    .routes
                    .insert(Interface::ScreenCast, bound.route.clone());
            }
        } else {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        Ok((bound, session))
    }

    pub async fn lock_context(&self, context: &Context) {
        let mut state = self.state.lock().await;
        let grants: Vec<Id> = state
            .effects
            .values()
            .filter(|effect| &effect.context == context && !effect.revoked)
            .map(|effect| effect.effect.grant.clone())
            .collect();
        let mut bindings = std::mem::take(&mut state.indicators);
        state.shares.apply_lock_indicator(&mut bindings, context);
        state.indicators = bindings;
        drop(state);
        for grant in grants {
            let _ = self.seal_effect(&grant).await;
            self.refresh_effect(&grant).await;
        }
    }

    pub async fn connection_lost(&self, connection_id: &Id) {
        let mut contexts = Vec::new();
        let mut grants = Vec::new();
        {
            let mut state = self.state.lock().await;
            state.shares.connection_lost(connection_id);
            let mut removed = Vec::new();
            for (key, binding) in &state.indicators {
                if &binding.connection_id == connection_id {
                    contexts.push(binding.context.clone());
                    removed.push(key.clone());
                }
            }
            for key in removed {
                state.indicators.remove(&key);
            }
            for effect in state.effects.values() {
                if effect.class == EffectClass::AppShare
                    && !effect.revoked
                    && !state
                        .indicators
                        .values()
                        .any(|binding| binding.context == effect.context && binding.valid)
                {
                    grants.push(effect.effect.grant.clone());
                }
            }
        }
        for grant in grants {
            let _ = self.seal_effect(&grant).await;
            self.refresh_effect(&grant).await;
        }
    }
}

#[derive(Debug, Clone)]
pub struct BoundCall {
    pub origin: Id,
    pub context: Context,
    pub route: Route,
    pub interface: Interface,
    pub request: RequestKey,
    pub app_label: String,
    pub parent: Option<WindowKey>,
    pub parent_raw: String,
    pub expires_at_ns: u64,
    pub recording: Option<crate::world::RecordingArm>,
}

pub enum PromptOutcome {
    Confirmed {
        consent: crate::world::PromptConsent,
        choices: Vec<PromptChoice>,
        deadline_ns: u64,
    },
    Cancelled,
    Closed,
    Failed(PortalError),
}

pub(crate) enum Flow<T> {
    Done(T),
    Cancelled,
    Closed,
    Failed(PortalError),
}

impl<T> Flow<T> {
    pub fn into_standard(self) -> StandardOutcome {
        match self {
            Flow::Done(_) => StandardOutcome::failed(),
            Flow::Cancelled => StandardOutcome::cancelled(),
            Flow::Closed => StandardOutcome::Closed,
            Flow::Failed(error) => StandardOutcome::failed_from(error),
        }
    }
}

#[async_trait]
pub trait PromptNavigator: Send + Sync {
    async fn on_navigate(
        &self,
        navigation: &PromptNavigate,
        current_revision: u64,
    ) -> PortalResult<Option<Vec<PromptChoice>>>;
}

fn observation_matches(
    origin: &FrontendOrigin,
    route: &Route,
    call: &StandardCall,
    now_ns: u64,
) -> bool {
    let Some(iface) = Interface::parse_any(&origin.interface) else {
        return false;
    };
    if iface != call.interface
        || origin.method != call.method
        || &origin.request.route != route
        || validate_unique_name(&origin.request.sender).is_err()
        || origin.request.request != call.handle
        || origin.request.session != call.session
        || validate_label(&origin.app_label).is_err()
        || origin.expires_at_ns.get() <= now_ns
    {
        return false;
    }
    if let Some(parent) = &call.parent_window {
        if &origin.parent_window != parent {
            return false;
        }
    }
    true
}

fn validate_checked_origin(
    checked: &CheckedOrigin,
    expected_request: &RequestKey,
    expected_interface: Interface,
    now_ns: u64,
) -> PortalResult<()> {
    if &checked.request != expected_request
        || Interface::parse_any(&checked.interface) != Some(expected_interface)
        || checked.expires_at_ns.get() <= now_ns
    {
        return Err(PortalError::with_detail(
            Reason::NotAuthorized,
            "origin check no longer matches the request",
        ));
    }
    Ok(())
}

/// The consent authority must echo exactly the offered choices for the
/// confirmed item set, without re-pointing any window or device.
pub(crate) fn validate_consumed_choices(
    consumed: &[PromptChoice],
    offered: &[PromptChoice],
    items: &[Id],
) -> PortalResult<()> {
    if consumed.len() != items.len() || items.is_empty() {
        return Err(PortalError::with_detail(
            Reason::NotAuthorized,
            "consent echo does not match the confirmed item set",
        ));
    }
    let offered_by_item: HashMap<&Id, &PromptChoice> = offered
        .iter()
        .map(|choice| (&choice.item, choice))
        .collect();
    let mut seen = std::collections::HashSet::new();
    for item in items {
        if !seen.insert(item) {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "confirmed items must be unique",
            ));
        }
        let expected = offered_by_item.get(item).ok_or_else(|| {
            PortalError::with_detail(Reason::NotAuthorized, "item was not offered")
        })?;
        let actual = consumed
            .iter()
            .find(|choice| &choice.item == item)
            .ok_or_else(|| {
                PortalError::with_detail(Reason::NotAuthorized, "consent echo is incomplete")
            })?;
        if actual != *expected {
            return Err(PortalError::with_detail(
                Reason::NotAuthorized,
                "consent echo re-pointed an offered object",
            ));
        }
    }
    Ok(())
}

pub(crate) fn option_u64(
    options: &serde_json::Map<String, Value>,
    key: &str,
    default: u64,
) -> PortalResult<u64> {
    match options.get(key) {
        None => Ok(default),
        Some(value) => value.as_u64().ok_or_else(|| {
            PortalError::with_detail(Reason::InvalidArgument, "numeric option has wrong type")
        }),
    }
}

pub(crate) fn option_bool(
    options: &serde_json::Map<String, Value>,
    key: &str,
    default: bool,
) -> PortalResult<bool> {
    match options.get(key) {
        None => Ok(default),
        Some(value) => value.as_bool().ok_or_else(|| {
            PortalError::with_detail(Reason::InvalidArgument, "boolean option has wrong type")
        }),
    }
}

#[async_trait]
impl PrivateHandler for PortalBackend {
    async fn handle_private(
        &self,
        endpoint: PrivateEndpointKind,
        peer: &PeerLink,
        op: &str,
        args: Value,
        fds: Vec<std::os::fd::OwnedFd>,
    ) -> PortalResult<(Value, Vec<std::os::fd::OwnedFd>)> {
        match endpoint {
            PrivateEndpointKind::RecordingBackend => {
                self.handle_recording_backend_private(peer, op, args).await
            }
            PrivateEndpointKind::Peer => self.handle_peer_private(peer, op, args, fds).await,
        }
    }
}
