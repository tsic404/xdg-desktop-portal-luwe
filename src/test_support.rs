#![cfg(test)]
#![allow(dead_code)]
#![allow(unused)]

use std::collections::{HashMap, VecDeque};
use std::os::fd::{IntoRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use crate::backend::{Interface, PortalBackend, RequestGate, StandardCall};
use crate::protocol::{
    Availability, CloseKind, CloseProof, Context, Counter, EffectKey, EffectKind, Endpoint, Id,
    PortalError, PortalResult, PromptChoice, PromptKind, PromptState, Reason, Ref, RequestKey,
    Route, SourceKind, WindowKey,
};
use crate::shares::test_context;
use crate::world::{
    Authority, BoundOrigin, CaptureReadback, CaptureRoute, CaptureRouteRecord, CaptureRoutes,
    CaptureStarted, CheckedOrigin, CheckedPeer, CheckedRole, Clock, ConsentResult, EffectFacts,
    FileEntry, FileKind, FileProvider, FrontendAccess, FrontendOrigin, FrontendPeer, HostAccess,
    HostEndpoint, InputCaps, InputReadback, IssuedConnection, MediaAccess, OriginObservation,
    PanelReadback, PanelRecord, PanelState, PeerProjection, PortalSelf, PrepareInputRequest,
    PreparedInput, PreparedVideo, PromptNavigate, PromptOpened, PromptReading,
    PublishServiceRequest, ReadPanelRequest, RecordingArm, RecordingFacts, RemoteConnection,
    ResourceState, SourceList, SourceWindow, StartCaptureRequest, StillStore, StreamNode,
    SubmitInputRequest, VideoReadback, World,
};

pub struct FakeClock {
    now: AtomicU64,
}

impl FakeClock {
    pub fn new(now: u64) -> Self {
        Self {
            now: AtomicU64::new(now),
        }
    }

    pub fn set(&self, now: u64) {
        self.now.store(now, Ordering::SeqCst);
    }

    pub fn advance(&self, delta: u64) {
        self.now.fetch_add(delta, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_ns(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone)]
pub enum FakeSelection {
    First,
    Last,
    All,
    Index(usize),
    ByLabel(String),
    None,
}

#[derive(Debug, Clone)]
pub enum FakePromptDecision {
    Confirm(FakeSelection),
    Cancel,
    Invalidate(Reason),
    Never,
}

#[derive(Debug, Clone)]
pub enum FakeEcho {
    Same,
    Empty,
    Repoint,
    Error(Reason),
}

#[derive(Debug, Clone)]
pub struct FakePromptBehavior {
    pub present_rounds: u32,
    pub navigate: Option<PromptNavigate>,
    pub navigate_item_label: Option<String>,
    pub decision: FakePromptDecision,
    pub input_decision: Option<FakePromptDecision>,
    pub echo: FakeEcho,
    pub open_error: Option<Reason>,
    pub set_choices_error: Option<Reason>,
    pub consume_error: Option<Reason>,
    pub consent_expires_delta: i64,
    pub override_items: Option<Vec<Id>>,
    pub consent_revision_override: Option<u64>,
}

impl Default for FakePromptBehavior {
    fn default() -> Self {
        Self {
            present_rounds: 1,
            navigate: None,
            navigate_item_label: None,
            decision: FakePromptDecision::Confirm(FakeSelection::First),
            input_decision: None,
            echo: FakeEcho::Same,
            open_error: None,
            set_choices_error: None,
            consume_error: None,
            consent_expires_delta: 30_000_000_000,
            override_items: None,
            consent_revision_override: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FakePrompt {
    pub id: Id,
    pub origin: Id,
    pub kind: PromptKind,
    pub revision: u64,
    pub choices: Vec<PromptChoice>,
    pub presented_rounds: u32,
    pub navigate_sent: bool,
    pub confirmed: Option<crate::world::PromptConsent>,
    pub cancelled: bool,
}

#[derive(Debug, Clone)]
pub struct OriginRule {
    pub interface: Interface,
    pub method: String,
    pub route: Route,
    pub sender: String,
    pub request: String,
    pub session: Option<String>,
    pub parent_window: String,
    pub app_label: String,
    pub expires_at_ns: u64,
    pub recording: Option<RecordingArm>,
    pub error: Option<Reason>,
    pub omit: bool,
}

#[derive(Debug, Clone)]
pub struct FakeEffect {
    pub facts: EffectFacts,
    pub origin: Id,
    pub kind: EffectKind,
}

#[derive(Debug, Clone)]
pub struct FakeCapture {
    pub request: StartCaptureRequest,
}

pub struct FakeState {
    pub now_ns: u64,
    pub contexts: Vec<Context>,
    pub routes: HashMap<Interface, Route>,
    pub peers: HashMap<Context, PeerProjection>,
    pub self_error: Option<Reason>,
    pub peers_error: Option<Reason>,
    pub peers_duplicate_route: Option<(Interface, Route)>,
    pub origins: HashMap<u32, OriginRule>,
    pub wildcard_origins: HashMap<Interface, std::collections::VecDeque<OriginRule>>,
    pub extra_claim_serials: HashMap<u32, Vec<Route>>,
    pub bound_origins: HashMap<Id, CheckedOrigin>,
    pub revoked_origins: HashMap<Id, Reason>,
    pub origin_check_errors: HashMap<Id, Reason>,
    pub effects: HashMap<Id, FakeEffect>,
    pub effect_bind_error: Option<Reason>,
    pub effect_check_errors: HashMap<Id, Reason>,
    pub recording_facts: Option<RecordingFacts>,
    pub recording_error: Option<Reason>,
    pub prompt_behavior: FakePromptBehavior,
    pub prompts: HashMap<Id, FakePrompt>,
    pub last_prompt: Option<Id>,
    pub open_prompt_calls: Vec<(Id, PromptKind, u64, Vec<PromptChoice>)>,
    pub set_choices_calls: Vec<(Id, u64, Vec<PromptChoice>)>,
    pub cancel_prompt_calls: Vec<Id>,
    pub consume_calls: Vec<(Id, Id, PromptKind, u64, Vec<Id>)>,
    pub parent_key: Option<WindowKey>,
    pub parent_error: Option<Reason>,
    pub parent_results: VecDeque<PortalResult<Option<WindowKey>>>,
    pub parent_calls: Vec<(Id, String)>,
    pub sources: Vec<SourceWindow>,
    pub sources_revision: u64,
    pub sources_error: Option<Reason>,
    pub sources_results: VecDeque<PortalResult<SourceList>>,
    pub sources_calls: Vec<(Id, SourceKind)>,
    pub capture_starts: Vec<FakeCapture>,
    pub capture_start_error: Option<Reason>,
    pub capture_readback: CaptureReadback,
    pub capture_readback_by_capture: HashMap<Id, CaptureReadback>,
    pub capture_read_error: Option<Reason>,
    pub capture_stop_calls: Vec<(EffectKey, Id)>,
    pub still_calls: Vec<(EffectKey, Id)>,
    pub still_only_once: bool,
    pub still_error: Option<Reason>,
    pub still_bytes: Vec<u8>,
    pub last_capture_windows: Vec<WindowKey>,
    pub media_prepare_error: Option<Reason>,
    pub media_streams_override: Option<Vec<StreamNode>>,
    pub media_prepares: Vec<(EffectKey, Id, String)>,
    pub media_enable_error: Option<Reason>,
    pub media_enables: Vec<(EffectKey, Id, Option<Id>)>,
    pub media_stops: Vec<(EffectKey, Id)>,
    pub media_issue_error: Option<Reason>,
    pub media_issues: Vec<(EffectKey, Id, Id)>,
    pub media_remote_error: Option<Reason>,
    pub media_remote_cookie: Option<Counter>,
    pub media_remote_streams: Option<Vec<u32>>,
    pub media_remote_expires_delta: i64,
    pub media_closes: Vec<(EffectKey, Id, Id)>,
    pub last_media_streams: Vec<StreamNode>,
    pub video_readback: VideoReadback,
    pub video_read_error: Option<Reason>,
    pub input_caps: InputCaps,
    pub input_caps_results: VecDeque<PortalResult<InputCaps>>,
    pub input_caps_error: Option<Reason>,
    pub input_caps_calls: Vec<(Id, WindowKey)>,
    pub prepared_input_override: Option<PreparedInput>,
    pub prepare_input_error: Option<Reason>,
    pub prepare_input_calls: Vec<PrepareInputRequest>,
    pub input_gate_readback: InputReadback,
    pub input_target_readback: InputReadback,
    pub input_gate_error: Option<Reason>,
    pub input_target_error: Option<Reason>,
    pub stop_input_calls: Vec<(EffectKey, Id)>,
    pub eis_calls: Vec<(EffectKey, Id)>,
    pub eis_error: Option<Reason>,
    pub submitted_inputs: Vec<SubmitInputRequest>,
    pub submit_error: Option<Reason>,
    pub peer_error: Option<Reason>,
    pub role_error: Option<Reason>,
    pub shell_role_instance: Id,
    pub shell_generation: Id,
    pub frontend_role: Id,
    pub media_role: Id,
    pub recorder_role: Id,
    pub recorder_generation: Id,
    pub panel_state: PanelState,
    pub panel_error: Option<Reason>,
    pub panel_layout_revision: u64,
    pub panel_calls: Vec<ReadPanelRequest>,
    pub panel_subscribe_error: Option<Reason>,
    pub capture_routes: Option<CaptureRoutes>,
    pub capture_routes_error: Option<Reason>,
    pub published_services: Vec<PublishServiceRequest>,
    pub publish_error: Option<Reason>,
}

pub struct FakeEnv {
    pub state: Arc<Mutex<FakeState>>,
    pub backend: Arc<PortalBackend>,
    pub world: Arc<World>,
    pub authority: Arc<FakeAuthority>,
    pub frontend: Arc<FakeFrontend>,
    pub host: Arc<FakeHost>,
    pub media: Arc<FakeMedia>,
    pub files: Arc<FakeFileProvider>,
    pub stills: Arc<FakeStillStore>,
    pub clock: Arc<FakeClock>,
    pub next_serial: AtomicU64,
}

#[derive(Clone)]
pub struct FakeAuthority {
    pub env: Arc<FakeEnvData>,
}

#[derive(Clone)]
pub struct FakeFrontend {
    pub env: Arc<FakeEnvData>,
}

#[derive(Clone)]
pub struct FakeHost {
    pub env: Arc<FakeEnvData>,
}

#[derive(Clone)]
pub struct FakeMedia {
    pub env: Arc<FakeEnvData>,
}

pub struct FakeEnvData {
    pub state: Arc<Mutex<FakeState>>,
    pub clock: Arc<FakeClock>,
}

pub struct FakeFileProvider {
    pub entries: Arc<Mutex<HashMap<PathBuf, Vec<FileEntry>>>>,
}

pub struct FakeStillStore {
    pub stored: Arc<Mutex<Vec<String>>>,
    pub discarded: Arc<Mutex<Vec<String>>>,
}

pub fn memfd(bytes: &[u8]) -> OwnedFd {
    use std::io::Write;
    let name = b"luwe-portal-test\0";
    let fd = unsafe { libc::memfd_create(name.as_ptr().cast(), libc::MFD_CLOEXEC) };
    assert!(fd >= 0, "memfd_create");
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    file.write_all(bytes).expect("write memfd");
    use std::io::Seek;
    file.seek(std::io::SeekFrom::Start(0)).expect("seek");
    let raw = file.into_raw_fd();
    unsafe { OwnedFd::from_raw_fd(raw) }
}

use std::os::fd::FromRawFd;

pub fn window_a(context: &Context) -> WindowKey {
    WindowKey {
        window: Ref {
            kind: "window".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
        host_generation: context.attachment_generation.clone(),
    }
}

pub fn window_b(context: &Context) -> WindowKey {
    WindowKey {
        window: Ref {
            kind: "window".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
        host_generation: context.attachment_generation.clone(),
    }
}

pub fn route_for(context: &Context, interface: Interface, frontend: &str) -> Route {
    Route {
        context: context.clone(),
        bus_instance: Id::new_random(),
        frontend: frontend.to_string(),
        portal_generation: Id::new_random(),
        backend_role_instance: Id::new_random(),
    }
}

fn endpoint(path: &str) -> Endpoint {
    Endpoint {
        socket_path: path.to_string(),
        generation: Id::new_random(),
    }
}

impl FakeEnv {
    pub fn new() -> Arc<Self> {
        Self::new_for_frontend(":1.42")
    }

    pub fn new_for_frontend(frontend_name: &str) -> Arc<Self> {
        let context = test_context();
        let frontend_name = frontend_name.to_string();
        let bus_instance = Id::new_random();
        let backend_role_instance = Id::new_random();
        let mut routes = HashMap::new();
        for interface in [
            Interface::FileChooser,
            Interface::Screenshot,
            Interface::ScreenCast,
            Interface::RemoteDesktop,
        ] {
            routes.insert(
                interface,
                Route {
                    context: context.clone(),
                    bus_instance: bus_instance.clone(),
                    frontend: frontend_name.clone(),
                    portal_generation: Id::new_random(),
                    backend_role_instance: backend_role_instance.clone(),
                },
            );
        }
        let host_control = endpoint("/fake/host");
        let media_endpoint = endpoint("/fake/media");
        let host_endpoint = HostEndpoint {
            control: host_control,
            panel_wayland: Availability::Unavailable {
                reason: Reason::NotReady,
            },
            host_generation: Id::new_random(),
        };
        let frontends: Vec<FrontendPeer> = routes
            .iter()
            .map(|(interface, route)| FrontendPeer {
                interface: interface.short().to_string(),
                route: route.clone(),
                control: endpoint("/fake/frontend"),
            })
            .collect();
        let mut peers = HashMap::new();
        peers.insert(
            context.clone(),
            PeerProjection {
                frontends,
                host: Availability::Bound {
                    value: host_endpoint.clone(),
                },
                media: Availability::Bound {
                    value: media_endpoint.clone(),
                },
            },
        );
        let now_ns = 1_000_000_000_000u64;
        let window = window_a(&context);
        let shell_role_instance = Id::new_random();
        let shell_generation = Id::new_random();
        let recorder_generation = Id::new_random();
        let state = FakeState {
            now_ns,
            contexts: vec![context.clone()],
            routes,
            peers,
            self_error: None,
            peers_error: None,
            peers_duplicate_route: None,
            origins: HashMap::new(),
            wildcard_origins: HashMap::new(),
            extra_claim_serials: HashMap::new(),
            bound_origins: HashMap::new(),
            revoked_origins: HashMap::new(),
            origin_check_errors: HashMap::new(),
            effects: HashMap::new(),
            effect_bind_error: None,
            effect_check_errors: HashMap::new(),
            recording_facts: None,
            recording_error: None,
            prompt_behavior: FakePromptBehavior::default(),
            prompts: HashMap::new(),
            last_prompt: None,
            open_prompt_calls: Vec::new(),
            set_choices_calls: Vec::new(),
            cancel_prompt_calls: Vec::new(),
            consume_calls: Vec::new(),
            parent_key: Some(window.clone()),
            parent_error: None,
            parent_results: VecDeque::new(),
            parent_calls: Vec::new(),
            sources: vec![SourceWindow {
                key: window.clone(),
                label: "Window A".into(),
            }],
            sources_revision: 1,
            sources_error: None,
            sources_results: VecDeque::new(),
            sources_calls: Vec::new(),
            capture_starts: Vec::new(),
            capture_start_error: None,
            capture_readback: CaptureReadback {
                state: ResourceState::Prepared,
                proof: None,
            },
            capture_readback_by_capture: HashMap::new(),
            capture_read_error: None,
            capture_stop_calls: Vec::new(),
            still_calls: Vec::new(),
            still_only_once: true,
            still_error: None,
            still_bytes: b"PNG-STILL".to_vec(),
            last_capture_windows: Vec::new(),
            media_prepare_error: None,
            media_streams_override: None,
            media_prepares: Vec::new(),
            media_enable_error: None,
            media_enables: Vec::new(),
            media_stops: Vec::new(),
            media_issue_error: None,
            media_issues: Vec::new(),
            media_remote_error: None,
            media_remote_cookie: None,
            media_remote_streams: None,
            media_remote_expires_delta: 30_000_000_000,
            media_closes: Vec::new(),
            last_media_streams: Vec::new(),
            video_readback: VideoReadback {
                state: ResourceState::Active,
                proof: None,
                first_frame: Some(Counter::new(1)),
                layout_revision: Some(Counter::new(1)),
            },
            video_read_error: None,
            input_caps: InputCaps {
                devices: 7,
                lease_generation: Id::new_random(),
            },
            input_caps_results: VecDeque::new(),
            input_caps_error: None,
            input_caps_calls: Vec::new(),
            prepared_input_override: None,
            prepare_input_error: None,
            prepare_input_calls: Vec::new(),
            input_gate_readback: InputReadback {
                state: ResourceState::Prepared,
                proof: None,
            },
            input_target_readback: InputReadback {
                state: ResourceState::Prepared,
                proof: None,
            },
            input_gate_error: None,
            input_target_error: None,
            stop_input_calls: Vec::new(),
            eis_calls: Vec::new(),
            eis_error: None,
            submitted_inputs: Vec::new(),
            submit_error: None,
            peer_error: None,
            role_error: None,
            shell_role_instance,
            shell_generation,
            frontend_role: Id::new_random(),
            media_role: Id::new_random(),
            recorder_role: Id::new_random(),
            recorder_generation,
            panel_state: PanelState::Mapped,
            panel_error: None,
            panel_layout_revision: 1,
            panel_calls: Vec::new(),
            panel_subscribe_error: None,
            capture_routes: None,
            capture_routes_error: None,
            published_services: Vec::new(),
            publish_error: None,
        };
        let state = Arc::new(Mutex::new(state));
        let clock = Arc::new(FakeClock::new(now_ns));
        let env_data = Arc::new(FakeEnvData {
            state: state.clone(),
            clock: clock.clone(),
        });
        let authority = Arc::new(FakeAuthority {
            env: env_data.clone(),
        });
        let frontend = Arc::new(FakeFrontend {
            env: env_data.clone(),
        });
        let host = Arc::new(FakeHost {
            env: env_data.clone(),
        });
        let media = Arc::new(FakeMedia {
            env: env_data.clone(),
        });
        let files = Arc::new(FakeFileProvider {
            entries: Arc::new(Mutex::new(HashMap::new())),
        });
        let stills = Arc::new(FakeStillStore {
            stored: Arc::new(Mutex::new(Vec::new())),
            discarded: Arc::new(Mutex::new(Vec::new())),
        });
        let world = Arc::new(World {
            authority: authority.clone(),
            frontend: frontend.clone(),
            host: host.clone(),
            media: media.clone(),
            files: files.clone(),
            stills: stills.clone(),
            clock: clock.clone(),
            prompt_poll: Duration::from_millis(1),
        });
        let backend = PortalBackend::new(world.clone());
        Arc::new(Self {
            state,
            backend,
            world,
            authority,
            frontend,
            host,
            media,
            files,
            stills,
            clock,
            next_serial: AtomicU64::new(1),
        })
    }

    pub fn context(&self) -> Context {
        self.state.lock().unwrap().contexts[0].clone()
    }

    pub fn set_now(&self, now_ns: u64) {
        self.clock.set(now_ns);
        self.state.lock().unwrap().now_ns = now_ns;
    }

    pub fn advance(&self, delta: u64) {
        self.set_now(self.clock.now_ns() + delta);
    }

    pub fn route(&self, interface: Interface) -> Route {
        self.state.lock().unwrap().routes[&interface].clone()
    }

    pub fn add_file(&self, directory: &str, name: &str, kind: FileKind) {
        let path = PathBuf::from(directory).join(name);
        self.files
            .entries
            .lock()
            .unwrap()
            .entry(PathBuf::from(directory))
            .or_default()
            .push(FileEntry {
                path,
                name: name.to_string(),
                kind,
            });
    }

    pub fn new_call(
        &self,
        interface: Interface,
        method: &str,
        handle: &str,
        session: Option<&str>,
        parent_window: Option<&str>,
        options: Value,
    ) -> StandardCall {
        let serial = self.next_serial.fetch_add(1, Ordering::SeqCst) as u32;
        let (route, now) = {
            let state = self.state.lock().unwrap();
            (state.routes[&interface].clone(), state.now_ns)
        };
        let parent = parent_window.unwrap_or_default().to_string();
        let rule = OriginRule {
            interface,
            method: method.to_string(),
            route: route.clone(),
            sender: ":1.500".into(),
            request: handle.to_string(),
            session: session.map(str::to_string),
            parent_window: parent,
            app_label: "Test App".into(),
            expires_at_ns: now + 120_000_000_000,
            recording: None,
            error: None,
            omit: false,
        };
        self.state.lock().unwrap().origins.insert(serial, rule);
        StandardCall {
            interface,
            method: method.to_string(),
            dispatch_serial: serial,
            sender: route.frontend,
            app_id: "org.example.App".into(),
            handle: handle.to_string(),
            session: session.map(str::to_string),
            parent_window: parent_window.map(str::to_string),
            options,
            input_event: None,
        }
    }

    pub fn with_origin<R>(&self, serial: u32, f: impl FnOnce(&mut OriginRule) -> R) -> R {
        let mut state = self.state.lock().unwrap();
        let rule = state.origins.get_mut(&serial).expect("origin rule");
        f(rule)
    }

    pub fn queue_wildcard_origin(&self, call: &StandardCall) {
        let mut state = self.state.lock().unwrap();
        let rule = state
            .origins
            .remove(&call.dispatch_serial)
            .expect("origin rule");
        state
            .wildcard_origins
            .entry(call.interface)
            .or_default()
            .push_back(rule);
    }

    pub fn call_open_file(
        &self,
        directory: &str,
        options: Value,
    ) -> (StandardCall, Arc<RequestGate>) {
        let call = self.new_call(
            Interface::FileChooser,
            "OpenFile",
            "/org/freedesktop/portal/desktop/request/1_500/file",
            None,
            Some("wayland:1"),
            options,
        );
        (call, RequestGate::new())
    }

    pub fn call_save_file(&self, options: Value) -> (StandardCall, Arc<RequestGate>) {
        let call = self.new_call(
            Interface::FileChooser,
            "SaveFile",
            "/org/freedesktop/portal/desktop/request/1_500/save",
            None,
            Some("wayland:1"),
            options,
        );
        (call, RequestGate::new())
    }

    pub fn call_save_files(&self, options: Value) -> (StandardCall, Arc<RequestGate>) {
        let call = self.new_call(
            Interface::FileChooser,
            "SaveFiles",
            "/org/freedesktop/portal/desktop/request/1_500/savefiles",
            None,
            Some("wayland:1"),
            options,
        );
        (call, RequestGate::new())
    }

    pub async fn add_indicator(&self) -> Id {
        let context = self.context();
        let host_generation = {
            let state = self.state.lock().unwrap();
            state
                .peers
                .get(&context)
                .and_then(|peers| peers.host.available())
                .map(|host| host.host_generation.clone())
                .unwrap_or_else(Id::new_random)
        };
        let binding_id = Id::new_random();
        let (shell_role_instance, shell_generation) = {
            let state = self.state.lock().unwrap();
            (
                state.shell_role_instance.clone(),
                state.shell_generation.clone(),
            )
        };
        let (output, host) = indicator_binding_json();
        let binding = crate::shares::IndicatorBinding {
            connection_id: Id::new_random(),
            cursor: Id::new_random(),
            context: context.clone(),
            output,
            host,
            host_generation,
            shell_role_instance,
            shell_generation,
            layout_revision: Counter::new(1),
            panel_cursor: Some(Id::new_random()),
            valid: true,
        };
        self.backend
            .state
            .lock()
            .await
            .indicators
            .insert(binding_id.clone(), binding);
        binding_id
    }
}

impl FakeEnvData {
    pub fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().unwrap()
    }
}

#[async_trait]
impl Authority for FakeAuthority {
    async fn read_portal_self(&self) -> PortalResult<PortalSelf> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.self_error {
            return Err(PortalError::new(reason));
        }
        Ok(PortalSelf {
            login: state.contexts[0].login.clone(),
            role_instance: Id::new_random(),
            launch_generation: Id::new_random(),
            contexts: state.contexts.clone(),
        })
    }

    async fn read_portal_peers(&self, context: &Context) -> PortalResult<PeerProjection> {
        let mut state = self.env.state.lock().unwrap();
        if let Some(reason) = state.peers_error {
            return Err(PortalError::new(reason));
        }
        let mut peers = state
            .peers
            .get(context)
            .cloned()
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        if let Some((interface, duplicate)) = state.peers_duplicate_route.clone() {
            peers.frontends.push(FrontendPeer {
                interface: interface.short().to_string(),
                route: duplicate,
                control: endpoint("/fake/frontend"),
            });
        }
        Ok(peers)
    }

    async fn check_portal_peer(
        &self,
        context: &Context,
        role: &str,
        endpoint_generation: Option<&Id>,
        _route: Option<&Route>,
        _peer_pidfd: OwnedFd,
    ) -> PortalResult<CheckedPeer> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.peer_error {
            return Err(PortalError::new(reason));
        }
        if !state.contexts.contains(context) {
            return Err(PortalError::new(Reason::NotAvailable));
        }
        let role_instance = match role {
            "shell" => state.shell_role_instance.clone(),
            "frontend" => state.frontend_role.clone(),
            "media" => state.media_role.clone(),
            _ => Id::new_random(),
        };
        let endpoint_generation = endpoint_generation
            .cloned()
            .unwrap_or_else(|| state.shell_generation.clone());
        Ok(CheckedPeer {
            context: context.clone(),
            role: role.to_string(),
            role_instance,
            endpoint_generation,
        })
    }

    async fn check_input_role(
        &self,
        _context: &Context,
        role: &str,
        _peer_pidfd: OwnedFd,
    ) -> PortalResult<CheckedRole> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.role_error {
            return Err(PortalError::new(reason));
        }
        if role != "recorder" {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        Ok(CheckedRole {
            role_instance: state.recorder_role.clone(),
            launch_generation: state.recorder_generation.clone(),
            expires_at_ns: Counter::new(state.now_ns + 60_000_000_000),
        })
    }

    async fn bind_portal_origin(
        &self,
        request: &RequestKey,
        interface: &str,
        _origin_pidfd: Option<OwnedFd>,
    ) -> PortalResult<BoundOrigin> {
        let mut state = self.env.state.lock().unwrap();
        let origin = Id::new_random();
        let expires_at_ns = Counter::new(state.now_ns + 60_000_000_000);
        state.bound_origins.insert(
            origin.clone(),
            CheckedOrigin {
                request: request.clone(),
                context: request.route.context.clone(),
                interface: interface.to_string(),
                expires_at_ns,
            },
        );
        Ok(BoundOrigin {
            origin,
            context: request.route.context.clone(),
        })
    }

    async fn check_portal_origin(&self, origin: &Id) -> PortalResult<CheckedOrigin> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.origin_check_errors.get(origin) {
            return Err(PortalError::new(*reason));
        }
        if let Some(reason) = state.revoked_origins.get(origin) {
            return Err(PortalError::new(*reason));
        }
        state
            .bound_origins
            .get(origin)
            .cloned()
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))
    }

    async fn bind_portal_effect(
        &self,
        effect: &EffectKey,
        origin: &Id,
        kind: EffectKind,
    ) -> PortalResult<()> {
        let mut state = self.env.state.lock().unwrap();
        if let Some(reason) = state.effect_bind_error {
            return Err(PortalError::new(reason));
        }
        let host_generation = state
            .peers
            .get(&effect.request.route.context)
            .and_then(|peers| peers.host.available())
            .map(|host| host.host_generation.clone())
            .unwrap_or_else(Id::new_random);
        let media_generation = state
            .peers
            .get(&effect.request.route.context)
            .and_then(|peers| peers.media.available())
            .map(|media| media.generation.clone());
        let facts = EffectFacts {
            context: effect.request.route.context.clone(),
            host_generation,
            media_generation,
            expires_at_ns: Counter::new(state.now_ns + 60_000_000_000),
        };
        let context = facts.context.clone();
        let expires_at_ns = Counter::new(state.now_ns + 60_000_000_000);
        state.effects.insert(
            effect.grant.clone(),
            FakeEffect {
                facts,
                origin: origin.clone(),
                kind,
            },
        );
        state
            .bound_origins
            .entry(origin.clone())
            .or_insert(CheckedOrigin {
                request: effect.request.clone(),
                context,
                interface: "screencast".into(),
                expires_at_ns,
            });
        Ok(())
    }

    async fn check_portal_effect(
        &self,
        effect: &EffectKey,
        _origin: &Id,
    ) -> PortalResult<EffectFacts> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.effect_check_errors.get(&effect.grant) {
            return Err(PortalError::new(*reason));
        }
        state
            .effects
            .get(&effect.grant)
            .map(|effect| effect.facts.clone())
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))
    }

    async fn check_portal_recording(
        &self,
        _origin: &Id,
        _recorder_generation: &Id,
    ) -> PortalResult<RecordingFacts> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.recording_error {
            return Err(PortalError::new(reason));
        }
        state
            .recording_facts
            .clone()
            .ok_or_else(|| PortalError::new(Reason::NotAuthorized))
    }

    async fn open_portal_prompt(
        &self,
        origin: &Id,
        kind: PromptKind,
        revision: &Counter,
        choices: &[PromptChoice],
    ) -> PortalResult<PromptOpened> {
        let mut state = self.env.state.lock().unwrap();
        if let Some(reason) = state.prompt_behavior.open_error {
            return Err(PortalError::new(reason));
        }
        let prompt = Id::new_random();
        let now = state.now_ns;
        state
            .open_prompt_calls
            .push((prompt.clone(), kind, revision.get(), choices.to_vec()));
        state.prompts.insert(
            prompt.clone(),
            FakePrompt {
                id: prompt.clone(),
                origin: origin.clone(),
                kind,
                revision: revision.get(),
                choices: choices.to_vec(),
                presented_rounds: 0,
                navigate_sent: false,
                confirmed: None,
                cancelled: false,
            },
        );
        state.last_prompt = Some(prompt.clone());
        Ok(PromptOpened {
            prompt,
            expires_at_ns: Counter::new(now + 60_000_000_000),
        })
    }

    async fn set_portal_choices(
        &self,
        prompt: &Id,
        revision: &Counter,
        choices: &[PromptChoice],
    ) -> PortalResult<()> {
        let mut state = self.env.state.lock().unwrap();
        if let Some(reason) = state.prompt_behavior.set_choices_error {
            return Err(PortalError::new(reason));
        }
        state
            .set_choices_calls
            .push((prompt.clone(), revision.get(), choices.to_vec()));
        let prompt = state
            .prompts
            .get_mut(prompt)
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        prompt.revision = revision.get();
        prompt.choices = choices.to_vec();
        Ok(())
    }

    async fn read_portal_prompt(&self, prompt: &Id) -> PortalResult<PromptReading> {
        let mut state = self.env.state.lock().unwrap();
        let now = state.now_ns;
        let behavior = state.prompt_behavior.clone();
        let Some(prompt_state) = state.prompts.get_mut(prompt) else {
            return Err(PortalError::new(Reason::NotAvailable));
        };
        if let Some(consent) = prompt_state.confirmed.clone() {
            return Ok(PromptReading {
                prompt: prompt_state.id.clone(),
                state: PromptState::Confirmed,
                navigate: None,
                consent: Some(consent),
                reason: None,
            });
        }
        if prompt_state.cancelled {
            return Ok(PromptReading {
                prompt: prompt_state.id.clone(),
                state: PromptState::Cancelled,
                navigate: None,
                consent: None,
                reason: None,
            });
        }
        if !prompt_state.navigate_sent {
            if let Some(mut navigation) = behavior.navigate.clone() {
                if navigation.revision.get() == 0 {
                    navigation.revision = Counter::new(prompt_state.revision);
                }
                if navigation.item.is_none() {
                    if let Some(label) = &behavior.navigate_item_label {
                        navigation.item = prompt_state
                            .choices
                            .iter()
                            .find(|choice| &choice.label == label)
                            .map(|choice| choice.item.clone());
                    }
                }
                prompt_state.navigate_sent = true;
                return Ok(PromptReading {
                    prompt: prompt_state.id.clone(),
                    state: PromptState::Presented,
                    navigate: Some(navigation),
                    consent: None,
                    reason: None,
                });
            }
        }
        if prompt_state.presented_rounds < behavior.present_rounds {
            prompt_state.presented_rounds += 1;
            return Ok(PromptReading {
                prompt: prompt_state.id.clone(),
                state: PromptState::Presented,
                navigate: None,
                consent: None,
                reason: None,
            });
        }
        let decision = if prompt_state.kind == PromptKind::Input {
            behavior
                .input_decision
                .clone()
                .unwrap_or_else(|| behavior.decision.clone())
        } else {
            behavior.decision.clone()
        };
        match decision {
            FakePromptDecision::Never => Ok(PromptReading {
                prompt: prompt_state.id.clone(),
                state: PromptState::Presented,
                navigate: None,
                consent: None,
                reason: None,
            }),
            FakePromptDecision::Cancel => {
                prompt_state.cancelled = true;
                Ok(PromptReading {
                    prompt: prompt_state.id.clone(),
                    state: PromptState::Cancelled,
                    navigate: None,
                    consent: None,
                    reason: None,
                })
            }
            FakePromptDecision::Invalidate(reason) => Ok(PromptReading {
                prompt: prompt_state.id.clone(),
                state: PromptState::Invalidated,
                navigate: None,
                consent: None,
                reason: Some(reason),
            }),
            FakePromptDecision::Confirm(selection) => {
                if prompt_state.choices.is_empty() {
                    prompt_state.cancelled = true;
                    return Ok(PromptReading {
                        prompt: prompt_state.id.clone(),
                        state: PromptState::Cancelled,
                        navigate: None,
                        consent: None,
                        reason: None,
                    });
                }
                let mut items: Vec<Id> = match &selection {
                    FakeSelection::First => vec![prompt_state.choices[0].item.clone()],
                    FakeSelection::Last => {
                        vec![prompt_state.choices[prompt_state.choices.len() - 1]
                            .item
                            .clone()]
                    }
                    FakeSelection::All => prompt_state
                        .choices
                        .iter()
                        .map(|choice| choice.item.clone())
                        .collect(),
                    FakeSelection::Index(index) => prompt_state
                        .choices
                        .get(*index)
                        .map(|choice| vec![choice.item.clone()])
                        .unwrap_or_default(),
                    FakeSelection::ByLabel(label) => prompt_state
                        .choices
                        .iter()
                        .filter(|choice| choice.label == *label)
                        .map(|choice| choice.item.clone())
                        .collect(),
                    FakeSelection::None => Vec::new(),
                };
                if let Some(override_items) = &behavior.override_items {
                    items = override_items.clone();
                }
                let revision = behavior
                    .consent_revision_override
                    .unwrap_or(prompt_state.revision);
                let expires_at_ns = (now as i64 + behavior.consent_expires_delta).max(0) as u64;
                let consent = crate::world::PromptConsent {
                    consent: Id::new_random(),
                    revision: Counter::new(revision),
                    items,
                    expires_at_ns: Counter::new(expires_at_ns),
                };
                prompt_state.confirmed = Some(consent.clone());
                Ok(PromptReading {
                    prompt: prompt_state.id.clone(),
                    state: PromptState::Confirmed,
                    navigate: None,
                    consent: Some(consent),
                    reason: None,
                })
            }
        }
    }

    async fn cancel_portal_prompt(&self, prompt: &Id) -> PortalResult<()> {
        let mut state = self.env.state.lock().unwrap();
        state.cancel_prompt_calls.push(prompt.clone());
        if let Some(prompt) = state.prompts.get_mut(prompt) {
            prompt.cancelled = true;
        }
        Ok(())
    }

    async fn consume_portal_consent(
        &self,
        _origin: &Id,
        consent: &Id,
        kind: PromptKind,
        revision: &Counter,
        items: &[Id],
    ) -> PortalResult<ConsentResult> {
        let mut state = self.env.state.lock().unwrap();
        state.consume_calls.push((
            Id::new_random(),
            consent.clone(),
            kind,
            revision.get(),
            items.to_vec(),
        ));
        let behavior = state.prompt_behavior.clone();
        if let Some(reason) = behavior.consume_error {
            return Err(PortalError::new(reason));
        }
        let prompt = state
            .prompts
            .values()
            .find(|prompt| {
                prompt
                    .confirmed
                    .as_ref()
                    .is_some_and(|confirmed| confirmed.consent == *consent)
            })
            .cloned()
            .ok_or_else(|| PortalError::new(Reason::NotAuthorized))?;
        if prompt.kind != kind
            || prompt.confirmed.as_ref().map(|c| c.revision) != Some(*revision)
            || prompt.confirmed.as_ref().map(|c| &c.items) != Some(&items.to_vec())
        {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        let confirmed = prompt.confirmed.expect("checked");
        let mut choices: Vec<PromptChoice> = Vec::new();
        for item in items {
            let choice = prompt
                .choices
                .iter()
                .find(|choice| &choice.item == item)
                .cloned()
                .ok_or_else(|| PortalError::new(Reason::NotAuthorized))?;
            choices.push(choice);
        }
        let choices = match behavior.echo {
            FakeEcho::Same => choices,
            FakeEcho::Empty => Vec::new(),
            FakeEcho::Repoint => {
                let mut changed = choices;
                if let Some(first) = changed.first_mut() {
                    if let Some(window) = &mut first.window {
                        window.window.id = Id::new_random();
                    } else if first.device.is_some() {
                        first.device = Some(4);
                    } else {
                        first.label = "repointed".into();
                    }
                }
                changed
            }
            FakeEcho::Error(reason) => return Err(PortalError::new(reason)),
        };
        Ok(ConsentResult {
            expires_at_ns: Counter::new(
                (state.now_ns as i64 + behavior.consent_expires_delta).max(0) as u64,
            ),
            choices,
        })
    }

    async fn read_portal_input_caps(
        &self,
        origin: &Id,
        window: &WindowKey,
    ) -> PortalResult<InputCaps> {
        let mut state = self.env.state.lock().unwrap();
        state
            .input_caps_calls
            .push((origin.clone(), window.clone()));
        if let Some(result) = state.input_caps_results.pop_front() {
            return result;
        }
        if let Some(reason) = state.input_caps_error {
            return Err(PortalError::new(reason));
        }
        Ok(state.input_caps.clone())
    }

    async fn prepare_portal_input(
        &self,
        request: &PrepareInputRequest,
    ) -> PortalResult<PreparedInput> {
        let mut state = self.env.state.lock().unwrap();
        state.prepare_input_calls.push(request.clone());
        if let Some(reason) = state.prepare_input_error {
            return Err(PortalError::new(reason));
        }
        if let Some(prepared) = &state.prepared_input_override {
            return Ok(prepared.clone());
        }
        Ok(PreparedInput {
            source: Id::new_random(),
            devices: request.devices,
            expires_at_ns: Counter::new(state.now_ns + 60_000_000_000),
        })
    }

    async fn read_portal_input_gate(
        &self,
        _effect: &EffectKey,
        _source: &Id,
    ) -> PortalResult<InputReadback> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.input_gate_error {
            return Err(PortalError::new(reason));
        }
        Ok(state.input_gate_readback.clone())
    }

    async fn stop_portal_input(&self, effect: &EffectKey, source: &Id) -> PortalResult<()> {
        self.env
            .state
            .lock()
            .unwrap()
            .stop_input_calls
            .push((effect.clone(), source.clone()));
        Ok(())
    }

    async fn open_portal_eis(&self, effect: &EffectKey, source: &Id) -> PortalResult<OwnedFd> {
        let mut state = self.env.state.lock().unwrap();
        state.eis_calls.push((effect.clone(), source.clone()));
        if let Some(reason) = state.eis_error {
            return Err(PortalError::new(reason));
        }
        Ok(memfd(b"EIS"))
    }

    async fn submit_portal_input(&self, request: &SubmitInputRequest) -> PortalResult<()> {
        let mut state = self.env.state.lock().unwrap();
        state.submitted_inputs.push(request.clone());
        if let Some(reason) = state.submit_error {
            return Err(PortalError::new(reason));
        }
        Ok(())
    }

    async fn read_capture_routes(&self, _login: &Ref) -> PortalResult<CaptureRoutes> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.capture_routes_error {
            return Err(PortalError::new(reason));
        }
        if let Some(routes) = &state.capture_routes {
            return Ok(routes.clone());
        }
        let routes = state
            .contexts
            .iter()
            .map(|context| CaptureRoute {
                context: context.clone(),
                screencast: Availability::Bound {
                    value: endpoint("/fake/portal/screencast"),
                },
                recording_backend_generation: Availability::Unavailable {
                    reason: Reason::NotReady,
                },
            })
            .collect();
        Ok(CaptureRoutes {
            cursor: Id::new_random(),
            sequence: Counter::new(1),
            record: CaptureRouteRecord {
                login: state.contexts[0].login.clone(),
                routes,
            },
        })
    }

    async fn publish_input_service(&self, request: &PublishServiceRequest) -> PortalResult<()> {
        let mut state = self.env.state.lock().unwrap();
        state.published_services.push(request.clone());
        if let Some(reason) = state.publish_error {
            return Err(PortalError::new(reason));
        }
        Ok(())
    }
}

#[async_trait]
impl FrontendAccess for FakeFrontend {
    async fn read_portal_origin(
        &self,
        route: &Route,
        interface: &str,
        dispatch_serial: u32,
    ) -> PortalResult<OriginObservation> {
        let mut state = self.env.state.lock().unwrap();
        let expected_interface = Interface::parse_any(interface)
            .ok_or_else(|| PortalError::new(Reason::InvalidArgument))?;
        let rule = state.origins.get(&dispatch_serial).cloned().or_else(|| {
            state
                .wildcard_origins
                .get_mut(&expected_interface)
                .and_then(|queue| queue.pop_front())
        });
        let Some(rule) = rule else {
            return Err(PortalError::new(Reason::NotAvailable));
        };
        if rule.omit {
            return Err(PortalError::new(Reason::NotAvailable));
        }
        if let Some(reason) = rule.error {
            return Err(PortalError::new(reason));
        }
        let claimed = route == &rule.route
            || state
                .extra_claim_serials
                .get(&dispatch_serial)
                .is_some_and(|routes| routes.contains(route));
        if expected_interface != rule.interface || !claimed {
            return Err(PortalError::new(Reason::NotAvailable));
        }
        let mut request = RequestKey {
            route: route.clone(),
            sender: rule.sender.clone(),
            request: rule.request.clone(),
            session: rule.session.clone(),
        };
        if route != &rule.route {
            request.route = route.clone();
        }
        Ok(OriginObservation {
            origin: FrontendOrigin {
                request,
                app_label: rule.app_label.clone(),
                interface: rule.interface.short().to_string(),
                method: rule.method.clone(),
                parent_window: rule.parent_window.clone(),
                expires_at_ns: Counter::new(rule.expires_at_ns),
                recording: rule.recording.clone(),
            },
            pidfd: None,
        })
    }

    async fn bind_portal_video(
        &self,
        _route: &Route,
        _effect: &EffectKey,
        _media: &Id,
    ) -> PortalResult<()> {
        Ok(())
    }
}

#[async_trait]
impl HostAccess for FakeHost {
    async fn check_portal_parent(
        &self,
        _route: &Route,
        origin: &Id,
        parent_window: &str,
    ) -> PortalResult<Option<WindowKey>> {
        let mut state = self.env.state.lock().unwrap();
        state
            .parent_calls
            .push((origin.clone(), parent_window.to_string()));
        if let Some(result) = state.parent_results.pop_front() {
            return result;
        }
        if let Some(reason) = state.parent_error {
            return Err(PortalError::new(reason));
        }
        if parent_window.is_empty() {
            Ok(None)
        } else {
            Ok(state.parent_key.clone())
        }
    }

    async fn read_portal_sources(
        &self,
        _route: &Route,
        origin: &Id,
        kind: SourceKind,
    ) -> PortalResult<SourceList> {
        let mut state = self.env.state.lock().unwrap();
        state.sources_calls.push((origin.clone(), kind));
        if let Some(result) = state.sources_results.pop_front() {
            return result;
        }
        if let Some(reason) = state.sources_error {
            return Err(PortalError::new(reason));
        }
        Ok(SourceList {
            revision: Counter::new(state.sources_revision),
            windows: state.sources.clone(),
        })
    }

    async fn start_portal_capture(
        &self,
        _route: &Route,
        request: &StartCaptureRequest,
    ) -> PortalResult<CaptureStarted> {
        let mut state = self.env.state.lock().unwrap();
        if let Some(reason) = state.capture_start_error {
            return Err(PortalError::new(reason));
        }
        let capture = Id::new_random();
        state.capture_starts.push(FakeCapture {
            request: request.clone(),
        });
        state.last_capture_windows = request.windows.clone();
        let now = state.now_ns;
        Ok(CaptureStarted {
            capture,
            expires_at_ns: Counter::new(now + 60_000_000_000),
        })
    }

    async fn take_portal_still(
        &self,
        _route: &Route,
        effect: &EffectKey,
        capture: &Id,
    ) -> PortalResult<OwnedFd> {
        let mut state = self.env.state.lock().unwrap();
        state.still_calls.push((effect.clone(), capture.clone()));
        if let Some(reason) = state.still_error {
            return Err(PortalError::new(reason));
        }
        if state.still_only_once && state.still_calls.len() > 1 {
            return Err(PortalError::new(Reason::NotAvailable));
        }
        let bytes = state.still_bytes.clone();
        Ok(memfd(&bytes))
    }

    async fn stop_portal_capture(
        &self,
        _route: &Route,
        effect: &EffectKey,
        capture: &Id,
    ) -> PortalResult<()> {
        self.env
            .state
            .lock()
            .unwrap()
            .capture_stop_calls
            .push((effect.clone(), capture.clone()));
        Ok(())
    }

    async fn read_portal_capture(
        &self,
        _route: &Route,
        _effect: &EffectKey,
        capture: &Id,
    ) -> PortalResult<CaptureReadback> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.capture_read_error {
            return Err(PortalError::new(reason));
        }
        Ok(state
            .capture_readback_by_capture
            .get(capture)
            .cloned()
            .unwrap_or_else(|| state.capture_readback.clone()))
    }

    async fn read_portal_panel(
        &self,
        _context: &Context,
        request: &ReadPanelRequest,
    ) -> PortalResult<PanelReadback> {
        let mut state = self.env.state.lock().unwrap();
        state.panel_calls.push(request.clone());
        if let Some(reason) = state.panel_error {
            return Err(PortalError::new(reason));
        }
        let now = state.now_ns;
        let _ = now;
        Ok(PanelReadback {
            cursor: Id::new_random(),
            sequence: Counter::new(1),
            record: PanelRecord {
                context: request.context.clone(),
                output: request.output.clone(),
                host: request.host.clone(),
                host_generation: state
                    .peers
                    .get(&request.context)
                    .and_then(|peers| peers.host.available())
                    .map(|host| host.host_generation.clone())
                    .unwrap_or_else(Id::new_random),
                shell_role_instance: request.shell_role_instance.clone(),
                layout_revision: Counter::new(state.panel_layout_revision),
                state: state.panel_state,
            },
        })
    }

    async fn subscribe_portal_panel(
        &self,
        _context: &Context,
        cursor: &Id,
    ) -> PortalResult<PanelReadback> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.panel_subscribe_error {
            return Err(PortalError::new(reason));
        }
        let request = state
            .panel_calls
            .last()
            .ok_or_else(|| PortalError::new(Reason::NotReady))?;
        Ok(PanelReadback {
            cursor: cursor.clone(),
            sequence: Counter::new(1),
            record: PanelRecord {
                context: request.context.clone(),
                output: request.output.clone(),
                host: request.host.clone(),
                host_generation: state
                    .peers
                    .get(&request.context)
                    .and_then(|peers| peers.host.available())
                    .map(|host| host.host_generation.clone())
                    .unwrap_or_else(Id::new_random),
                shell_role_instance: request.shell_role_instance.clone(),
                layout_revision: Counter::new(state.panel_layout_revision),
                state: state.panel_state,
            },
        })
    }

    async fn read_portal_input_target(
        &self,
        _route: &Route,
        _effect: &EffectKey,
        _source: &Id,
    ) -> PortalResult<InputReadback> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.input_target_error {
            return Err(PortalError::new(reason));
        }
        Ok(state.input_target_readback.clone())
    }
}

#[async_trait]
impl MediaAccess for FakeMedia {
    async fn prepare_portal_video(
        &self,
        _route: &Route,
        effect: &EffectKey,
        _origin: &Id,
        capture: &Id,
    ) -> PortalResult<PreparedVideo> {
        let mut state = self.env.state.lock().unwrap();
        state
            .media_prepares
            .push((effect.clone(), capture.clone(), "prepare".into()));
        if let Some(reason) = state.media_prepare_error {
            return Err(PortalError::new(reason));
        }
        let streams = if let Some(streams) = &state.media_streams_override {
            streams.clone()
        } else {
            state
                .last_capture_windows
                .iter()
                .enumerate()
                .map(|(index, window)| StreamNode {
                    node: 101 + index as u32,
                    window: window.clone(),
                })
                .collect()
        };
        state.last_media_streams = streams.clone();
        let now = state.now_ns;
        Ok(PreparedVideo {
            media: Id::new_random(),
            streams,
            expires_at_ns: Counter::new(now + 60_000_000_000),
        })
    }

    async fn issue_portal_remote(
        &self,
        _route: &Route,
        effect: &EffectKey,
        media: &Id,
        open_id: &Id,
    ) -> PortalResult<IssuedConnection> {
        let mut state = self.env.state.lock().unwrap();
        state
            .media_issues
            .push((effect.clone(), media.clone(), open_id.clone()));
        if let Some(reason) = state.media_issue_error {
            return Err(PortalError::new(reason));
        }
        Ok(IssuedConnection {
            media: media.clone(),
            open_id: open_id.clone(),
            handle_kind: "portal_video_connection".into(),
            fd: memfd(b"PW"),
        })
    }

    async fn read_portal_remote(
        &self,
        _route: &Route,
        _effect: &EffectKey,
        media: &Id,
        open_id: &Id,
    ) -> PortalResult<RemoteConnection> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.media_remote_error {
            return Err(PortalError::new(reason));
        }
        let stream_ids = state.media_remote_streams.clone().unwrap_or_else(|| {
            state
                .last_media_streams
                .iter()
                .map(|stream| stream.node)
                .collect()
        });
        Ok(RemoteConnection {
            open_id: open_id.clone(),
            remote_cookie: state
                .media_remote_cookie
                .unwrap_or_else(|| Counter::new(77)),
            stream_ids,
            expires_at_ns: Counter::new(
                (state.now_ns as i64 + state.media_remote_expires_delta).max(0) as u64,
            ),
        })
    }

    async fn close_portal_remote(
        &self,
        _route: &Route,
        effect: &EffectKey,
        media: &Id,
        open_id: &Id,
    ) -> PortalResult<()> {
        self.env.state.lock().unwrap().media_closes.push((
            effect.clone(),
            media.clone(),
            open_id.clone(),
        ));
        Ok(())
    }

    async fn enable_portal_video(
        &self,
        _route: &Route,
        effect: &EffectKey,
        media: &Id,
        source: Option<&Id>,
    ) -> PortalResult<()> {
        let mut state = self.env.state.lock().unwrap();
        state
            .media_enables
            .push((effect.clone(), media.clone(), source.cloned()));
        if let Some(reason) = state.media_enable_error {
            return Err(PortalError::new(reason));
        }
        Ok(())
    }

    async fn stop_portal_video(
        &self,
        _route: &Route,
        effect: &EffectKey,
        media: &Id,
    ) -> PortalResult<()> {
        self.env
            .state
            .lock()
            .unwrap()
            .media_stops
            .push((effect.clone(), media.clone()));
        Ok(())
    }

    async fn read_portal_video(
        &self,
        _route: &Route,
        _effect: &EffectKey,
        _media: &Id,
    ) -> PortalResult<VideoReadback> {
        let state = self.env.state.lock().unwrap();
        if let Some(reason) = state.video_read_error {
            return Err(PortalError::new(reason));
        }
        Ok(state.video_readback.clone())
    }
}

#[async_trait]
impl FileProvider for FakeFileProvider {
    async fn list(&self, directory: &Path) -> PortalResult<Vec<FileEntry>> {
        self.entries
            .lock()
            .unwrap()
            .get(directory)
            .cloned()
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))
    }
}

#[async_trait]
impl StillStore for FakeStillStore {
    async fn store(&self, _image: OwnedFd) -> PortalResult<String> {
        let mut stored = self.stored.lock().unwrap();
        let uri = format!("file:///fake/still-{}.png", stored.len() + 1);
        stored.push(uri.clone());
        Ok(uri)
    }

    async fn discard(&self, uri: &str) {
        self.discarded.lock().unwrap().push(uri.to_string());
    }
}

pub fn indicator_binding_json() -> (Ref, Ref) {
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

pub fn close_proof(
    effect: &EffectKey,
    kind: CloseKind,
    resource: &Id,
    writer_generation: &Id,
    closed_at_ns: u64,
) -> CloseProof {
    CloseProof {
        effect: effect.clone(),
        writer_generation: writer_generation.clone(),
        resource: resource.clone(),
        kind,
        closed_at_ns: Counter::new(closed_at_ns),
    }
}

pub fn ok_results(outcome: crate::backend::StandardOutcome) -> crate::backend::StandardResults {
    match outcome {
        crate::backend::StandardOutcome::Response { code: 0, results } => results,
        crate::backend::StandardOutcome::Response { code, .. } => {
            panic!("expected success response, got {code}")
        }
        crate::backend::StandardOutcome::Closed => panic!("expected success response, got Closed"),
        crate::backend::StandardOutcome::Fd(_) => panic!("expected success response, got Fd"),
    }
}

pub fn expect_code(outcome: crate::backend::StandardOutcome, expected: u32) {
    match outcome {
        crate::backend::StandardOutcome::Response { code, .. } => {
            assert_eq!(code, expected)
        }
        crate::backend::StandardOutcome::Closed => {
            assert_eq!(expected, 0, "Closed is not a standard response code")
        }
        crate::backend::StandardOutcome::Fd(_) => panic!("expected response, got Fd"),
    }
}

pub fn expect_closed(outcome: crate::backend::StandardOutcome) {
    assert!(
        matches!(outcome, crate::backend::StandardOutcome::Closed),
        "expected Closed outcome"
    );
}

pub fn text_array(results: &crate::backend::StandardResults, key: &str) -> Vec<String> {
    match results.values.get(key) {
        Some(crate::backend::ResultValue::TextArray(values)) => values.clone(),
        other => panic!("expected text array for {key}, got {other:?}"),
    }
}

pub fn result_text(results: &crate::backend::StandardResults, key: &str) -> String {
    match results.values.get(key) {
        Some(crate::backend::ResultValue::Text(value)) => value.clone(),
        other => panic!("expected text for {key}, got {other:?}"),
    }
}

pub fn result_u32(results: &crate::backend::StandardResults, key: &str) -> u32 {
    match results.values.get(key) {
        Some(crate::backend::ResultValue::U32(value)) => *value,
        other => panic!("expected u32 for {key}, got {other:?}"),
    }
}
