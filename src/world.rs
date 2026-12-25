//! Contract-boundary types and traits for the external authorities the
//! portal backend coordinates (`managed-effects-v1.md` C-35–C-39).

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::protocol::{
    Availability, CloseKind, CloseProof, Context, Counter, EffectKey, EffectKind, Endpoint, Id,
    PortalError, PortalResult, PromptChoice, PromptKind, PromptState, Reason, Ref, RequestKey,
    Route, SourceKind, WindowKey,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortalSelf {
    pub login: Ref,
    pub role_instance: Id,
    pub launch_generation: Id,
    pub contexts: Vec<Context>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontendPeer {
    pub interface: String,
    pub route: Route,
    pub control: Endpoint,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEndpoint {
    pub control: Endpoint,
    pub panel_wayland: Availability<Endpoint>,
    pub host_generation: Id,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerProjection {
    pub frontends: Vec<FrontendPeer>,
    pub host: Availability<HostEndpoint>,
    pub media: Availability<Endpoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedPeer {
    pub context: Context,
    pub role: String,
    pub role_instance: Id,
    pub endpoint_generation: Id,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedRole {
    pub role_instance: Id,
    pub launch_generation: Id,
    pub expires_at_ns: Counter,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingArm {
    pub arm: Id,
    pub recorder_generation: Id,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontendOrigin {
    pub request: RequestKey,
    pub app_label: String,
    pub interface: String,
    pub method: String,
    pub parent_window: String,
    pub expires_at_ns: Counter,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recording: Option<RecordingArm>,
}

pub struct OriginObservation {
    pub origin: FrontendOrigin,
    /// Live process reference returned by `read_portal_origin`.
    pub pidfd: Option<OwnedFd>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundOrigin {
    pub origin: Id,
    pub context: Context,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedOrigin {
    pub request: RequestKey,
    pub context: Context,
    pub interface: String,
    pub expires_at_ns: Counter,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectFacts {
    pub context: Context,
    pub host_generation: Id,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_generation: Option<Id>,
    pub expires_at_ns: Counter,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingFacts {
    pub shell_role_instance: Id,
    pub recorder_generation: Id,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptOpened {
    pub prompt: Id,
    pub expires_at_ns: Counter,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptNavigate {
    pub revision: Counter,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basename: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptConsent {
    pub consent: Id,
    pub revision: Counter,
    pub items: Vec<Id>,
    pub expires_at_ns: Counter,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptReading {
    pub prompt: Id,
    pub state: PromptState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navigate: Option<PromptNavigate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consent: Option<PromptConsent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentResult {
    pub expires_at_ns: Counter,
    pub choices: Vec<PromptChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputCaps {
    pub devices: u32,
    pub lease_generation: Id,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedInput {
    pub source: Id,
    pub devices: u32,
    pub expires_at_ns: Counter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceState {
    Prepared,
    Active,
    Closing,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputReadback {
    pub state: ResourceState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<CloseProof>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureReadback {
    pub state: ResourceState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<CloseProof>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoReadback {
    pub state: ResourceState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<CloseProof>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_frame: Option<Counter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_revision: Option<Counter>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceWindow {
    pub key: WindowKey,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceList {
    pub revision: Counter,
    pub windows: Vec<SourceWindow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureStarted {
    pub capture: Id,
    pub expires_at_ns: Counter,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamNode {
    pub node: u32,
    pub window: WindowKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedVideo {
    pub media: Id,
    pub streams: Vec<StreamNode>,
    pub expires_at_ns: Counter,
}

pub struct IssuedConnection {
    pub media: Id,
    pub open_id: Id,
    pub handle_kind: String,
    pub fd: OwnedFd,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteConnection {
    pub open_id: Id,
    pub remote_cookie: Counter,
    pub stream_ids: Vec<u32>,
    pub expires_at_ns: Counter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelState {
    Mapped,
    Invalidated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelRecord {
    pub context: Context,
    pub output: Ref,
    pub host: Ref,
    pub host_generation: Id,
    pub shell_role_instance: Id,
    pub layout_revision: Counter,
    pub state: PanelState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelReadback {
    pub cursor: Id,
    pub sequence: Counter,
    pub record: PanelRecord,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureRoute {
    pub context: Context,
    pub screencast: Availability<Endpoint>,
    pub recording_backend_generation: Availability<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureRouteRecord {
    pub login: Ref,
    pub routes: Vec<CaptureRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureRoutes {
    pub cursor: Id,
    pub sequence: Counter,
    pub record: CaptureRouteRecord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceKind {
    Screenshot,
    Screencast,
    Recorder,
    RecordingBackend,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishServiceRequest {
    pub context: Context,
    pub kind: ServiceKind,
    pub endpoint: Availability<Endpoint>,
    pub previous_generation: Option<Id>,
    pub portal_generation: Option<Id>,
    pub backend_generation: Option<Id>,
    pub backend_role_instance: Option<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareInputRequest {
    pub effect: EffectKey,
    pub origin: Id,
    pub media: Id,
    pub window: WindowKey,
    pub devices: u32,
    pub lease_generation: Id,
    pub consent: Id,
    pub revision: Counter,
    pub items: Vec<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitInputRequest {
    pub effect: EffectKey,
    pub source: Id,
    pub event_id: Id,
    pub event: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartCaptureRequest {
    pub effect: EffectKey,
    pub origin: Id,
    pub kind: EffectKind,
    pub consent: Id,
    pub revision: Counter,
    pub items: Vec<Id>,
    pub windows: Vec<WindowKey>,
    pub expires_at_ns: Counter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadPanelRequest {
    pub context: Context,
    pub output: Ref,
    pub host: Ref,
    pub shell_role_instance: Id,
}

#[async_trait]
pub trait Clock: Send + Sync {
    fn now_ns(&self) -> u64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ns(&self) -> u64 {
        let mut timespec = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let result = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut timespec) };
        if result != 0 {
            return 0;
        }
        (timespec.tv_sec as u64) * 1_000_000_000 + (timespec.tv_nsec as u64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileKind {
    File,
    Directory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: PathBuf,
    pub name: String,
    pub kind: FileKind,
}

#[async_trait]
pub trait FileProvider: Send + Sync {
    async fn list(&self, directory: &Path) -> PortalResult<Vec<FileEntry>>;
}

#[async_trait]
pub trait StillStore: Send + Sync {
    async fn store(&self, image: OwnedFd) -> PortalResult<String>;
    async fn discard(&self, uri: &str);
}

#[async_trait]
pub trait Authority: Send + Sync {
    async fn read_portal_self(&self) -> PortalResult<PortalSelf>;
    async fn read_portal_peers(&self, context: &Context) -> PortalResult<PeerProjection>;
    async fn check_portal_peer(
        &self,
        context: &Context,
        role: &str,
        endpoint_generation: Option<&Id>,
        route: Option<&Route>,
        peer_pidfd: OwnedFd,
    ) -> PortalResult<CheckedPeer>;
    async fn check_input_role(
        &self,
        context: &Context,
        role: &str,
        peer_pidfd: OwnedFd,
    ) -> PortalResult<CheckedRole>;
    async fn bind_portal_origin(
        &self,
        request: &RequestKey,
        interface: &str,
        origin_pidfd: Option<OwnedFd>,
    ) -> PortalResult<BoundOrigin>;
    async fn check_portal_origin(&self, origin: &Id) -> PortalResult<CheckedOrigin>;
    async fn bind_portal_effect(
        &self,
        effect: &EffectKey,
        origin: &Id,
        kind: EffectKind,
    ) -> PortalResult<()>;
    async fn check_portal_effect(
        &self,
        effect: &EffectKey,
        origin: &Id,
    ) -> PortalResult<EffectFacts>;
    async fn check_portal_recording(
        &self,
        origin: &Id,
        recorder_generation: &Id,
    ) -> PortalResult<RecordingFacts>;
    async fn open_portal_prompt(
        &self,
        origin: &Id,
        kind: PromptKind,
        revision: &Counter,
        choices: &[PromptChoice],
    ) -> PortalResult<PromptOpened>;
    async fn set_portal_choices(
        &self,
        prompt: &Id,
        revision: &Counter,
        choices: &[PromptChoice],
    ) -> PortalResult<()>;
    async fn read_portal_prompt(&self, prompt: &Id) -> PortalResult<PromptReading>;
    async fn cancel_portal_prompt(&self, prompt: &Id) -> PortalResult<()>;
    async fn consume_portal_consent(
        &self,
        origin: &Id,
        consent: &Id,
        kind: PromptKind,
        revision: &Counter,
        items: &[Id],
    ) -> PortalResult<ConsentResult>;
    async fn read_portal_input_caps(
        &self,
        origin: &Id,
        window: &WindowKey,
    ) -> PortalResult<InputCaps>;
    async fn prepare_portal_input(
        &self,
        request: &PrepareInputRequest,
    ) -> PortalResult<PreparedInput>;
    async fn read_portal_input_gate(
        &self,
        effect: &EffectKey,
        source: &Id,
    ) -> PortalResult<InputReadback>;
    async fn stop_portal_input(&self, effect: &EffectKey, source: &Id) -> PortalResult<()>;
    async fn open_portal_eis(&self, effect: &EffectKey, source: &Id) -> PortalResult<OwnedFd>;
    async fn submit_portal_input(&self, request: &SubmitInputRequest) -> PortalResult<()>;
    async fn read_capture_routes(&self, login: &Ref) -> PortalResult<CaptureRoutes>;
    async fn publish_input_service(&self, request: &PublishServiceRequest) -> PortalResult<()>;
}

#[async_trait]
pub trait FrontendAccess: Send + Sync {
    async fn read_portal_origin(
        &self,
        route: &Route,
        interface: &str,
        dispatch_serial: u32,
    ) -> PortalResult<OriginObservation>;
    async fn bind_portal_video(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
    ) -> PortalResult<()>;
}

#[async_trait]
pub trait HostAccess: Send + Sync {
    async fn check_portal_parent(
        &self,
        route: &Route,
        origin: &Id,
        parent_window: &str,
    ) -> PortalResult<Option<WindowKey>>;
    async fn read_portal_sources(
        &self,
        route: &Route,
        origin: &Id,
        kind: SourceKind,
    ) -> PortalResult<SourceList>;
    async fn start_portal_capture(
        &self,
        route: &Route,
        request: &StartCaptureRequest,
    ) -> PortalResult<CaptureStarted>;
    async fn take_portal_still(
        &self,
        route: &Route,
        effect: &EffectKey,
        capture: &Id,
    ) -> PortalResult<OwnedFd>;
    async fn stop_portal_capture(
        &self,
        route: &Route,
        effect: &EffectKey,
        capture: &Id,
    ) -> PortalResult<()>;
    async fn read_portal_capture(
        &self,
        route: &Route,
        effect: &EffectKey,
        capture: &Id,
    ) -> PortalResult<CaptureReadback>;
    async fn read_portal_panel(
        &self,
        context: &Context,
        request: &ReadPanelRequest,
    ) -> PortalResult<PanelReadback>;
    async fn subscribe_portal_panel(
        &self,
        context: &Context,
        cursor: &Id,
    ) -> PortalResult<PanelReadback>;
    async fn read_portal_input_target(
        &self,
        route: &Route,
        effect: &EffectKey,
        source: &Id,
    ) -> PortalResult<InputReadback>;
}

#[async_trait]
pub trait MediaAccess: Send + Sync {
    async fn prepare_portal_video(
        &self,
        route: &Route,
        effect: &EffectKey,
        origin: &Id,
        capture: &Id,
    ) -> PortalResult<PreparedVideo>;
    async fn issue_portal_remote(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
        open_id: &Id,
    ) -> PortalResult<IssuedConnection>;
    async fn read_portal_remote(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
        open_id: &Id,
    ) -> PortalResult<RemoteConnection>;
    async fn close_portal_remote(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
        open_id: &Id,
    ) -> PortalResult<()>;
    async fn enable_portal_video(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
        source: Option<&Id>,
    ) -> PortalResult<()>;
    async fn stop_portal_video(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
    ) -> PortalResult<()>;
    async fn read_portal_video(
        &self,
        route: &Route,
        effect: &EffectKey,
        media: &Id,
    ) -> PortalResult<VideoReadback>;
}

pub struct World {
    pub authority: Arc<dyn Authority>,
    pub frontend: Arc<dyn FrontendAccess>,
    pub host: Arc<dyn HostAccess>,
    pub media: Arc<dyn MediaAccess>,
    pub files: Arc<dyn FileProvider>,
    pub stills: Arc<dyn StillStore>,
    pub clock: Arc<dyn Clock>,
    pub prompt_poll: std::time::Duration,
}

impl World {
    pub fn now_ns(&self) -> u64 {
        self.clock.now_ns()
    }

    pub fn expired(request_expires_at_ns: u64, now_ns: u64) -> bool {
        now_ns >= request_expires_at_ns
    }

    pub fn close_proof_matches(
        proof: &Option<CloseProof>,
        effect: &EffectKey,
        kind: CloseKind,
        resource: &Id,
        writer_generation: Option<&Id>,
    ) -> PortalResult<()> {
        let proof = proof.as_ref().ok_or_else(|| {
            PortalError::with_detail(Reason::NotReady, "writer has not reported close proof")
        })?;
        proof.validate_for(effect, kind, resource, writer_generation)
    }
}
