//! Shared private-channel vocabulary from the frozen managed portal effects
//! contract (`managed-effects-v1.md` and `login-input-v1.md` C-222).

use std::collections::HashSet;
use std::fmt;

use rand::RngCore;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

pub const PORTAL_EFFECTS_SCHEMA: &str = "org.luwe.portal.effects";
pub const PORTAL_EFFECTS_MAJOR: u16 = 1;
pub const PORTAL_EFFECTS_MINOR: u16 = 0;
pub const MAX_MESSAGE_BYTES: usize = 65_536;
pub const MAX_PATH_BYTES: usize = 107;
pub const MAX_DBUS_PATH_BYTES: usize = 1024;
pub const MAX_LABEL_BYTES: usize = 256;
pub const MAX_BASENAME_BYTES: usize = 255;
pub const MAX_UNIQUE_NAME_BYTES: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reason {
    ProtocolMismatch,
    InvalidArgument,
    Unsupported,
    Unauthenticated,
    AuthorityUnavailable,
    NotAvailable,
    NotAuthorized,
    NotReady,
    StaleGeneration,
    StaleRevision,
    RequestExpired,
    Revoked,
    Conflict,
    ResourceLimit,
    ResyncRequired,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::ProtocolMismatch => "protocol_mismatch",
            Reason::InvalidArgument => "invalid_argument",
            Reason::Unsupported => "unsupported",
            Reason::Unauthenticated => "unauthenticated",
            Reason::AuthorityUnavailable => "authority_unavailable",
            Reason::NotAvailable => "not_available",
            Reason::NotAuthorized => "not_authorized",
            Reason::NotReady => "not_ready",
            Reason::StaleGeneration => "stale_generation",
            Reason::StaleRevision => "stale_revision",
            Reason::RequestExpired => "request_expired",
            Reason::Revoked => "revoked",
            Reason::Conflict => "conflict",
            Reason::ResourceLimit => "resource_limit",
            Reason::ResyncRequired => "resync_required",
        }
    }

    pub fn parse(text: &str) -> Option<Reason> {
        Some(match text {
            "protocol_mismatch" => Reason::ProtocolMismatch,
            "invalid_argument" => Reason::InvalidArgument,
            "unsupported" => Reason::Unsupported,
            "unauthenticated" => Reason::Unauthenticated,
            "authority_unavailable" => Reason::AuthorityUnavailable,
            "not_available" => Reason::NotAvailable,
            "not_authorized" => Reason::NotAuthorized,
            "not_ready" => Reason::NotReady,
            "stale_generation" => Reason::StaleGeneration,
            "stale_revision" => Reason::StaleRevision,
            "request_expired" => Reason::RequestExpired,
            "revoked" => Reason::Revoked,
            "conflict" => Reason::Conflict,
            "resource_limit" => Reason::ResourceLimit,
            "resync_required" => Reason::ResyncRequired,
            _ => return None,
        })
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Serialize for Reason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Reason {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Reason::parse(&text).ok_or_else(|| serde::de::Error::custom("unknown reason"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalError {
    pub reason: Reason,
    pub detail: Option<String>,
}

impl PortalError {
    pub fn new(reason: Reason) -> Self {
        Self {
            reason,
            detail: None,
        }
    }

    pub fn with_detail(reason: Reason, detail: impl Into<String>) -> Self {
        Self {
            reason,
            detail: Some(detail.into()),
        }
    }
}

impl From<Reason> for PortalError {
    fn from(reason: Reason) -> Self {
        Self::new(reason)
    }
}

impl fmt::Display for PortalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.detail {
            Some(detail) => write!(formatter, "{}: {detail}", self.reason),
            None => write!(formatter, "{}", self.reason),
        }
    }
}

impl std::error::Error for PortalError {}

pub type PortalResult<T> = Result<T, PortalError>;

fn is_lower_hex(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(String);

impl Id {
    pub fn parse(text: &str) -> PortalResult<Self> {
        if text.len() != 32 || !is_lower_hex(text) {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "id must be 32 lowercase hex characters",
            ));
        }
        Ok(Self(text.to_string()))
    }

    pub fn new_random() -> Self {
        let mut bytes = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let mut text = String::with_capacity(32);
        for byte in bytes {
            text.push(char::from_digit((byte >> 4) as u32, 16).expect("hex digit"));
            text.push(char::from_digit((byte & 0x0f) as u32, 16).expect("hex digit"));
        }
        Self(text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Id {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Id::parse(&text).map_err(|error| serde::de::Error::custom(error.to_string()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Counter(u64);

impl Counter {
    pub fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn parse(text: &str) -> PortalResult<Self> {
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "counter must be decimal",
            ));
        }
        if text.len() > 1 && text.starts_with('0') {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "counter must not have leading zeros",
            ));
        }
        let value = text
            .parse::<u64>()
            .map_err(|_| PortalError::with_detail(Reason::InvalidArgument, "counter overflow"))?;
        Ok(Self(value))
    }

    pub fn get(self) -> u64 {
        self.0
    }

    pub fn non_zero(self) -> PortalResult<Self> {
        if self.0 == 0 {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "counter revision and sequence start at one",
            ));
        }
        Ok(self)
    }
}

impl fmt::Display for Counter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl Serialize for Counter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for Counter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Counter::parse(&text).map_err(|error| serde::de::Error::custom(error.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub socket_path: String,
    pub generation: Id,
}

impl Endpoint {
    pub fn validate(&self) -> PortalResult<()> {
        validate_unix_path(&self.socket_path)
    }
}

pub fn validate_unix_path(path: &str) -> PortalResult<()> {
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || !path.starts_with('/')
        || path.contains('\0')
    {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "path must be an absolute Unix path within 107 bytes",
        ));
    }
    for segment in path.split('/').skip(1) {
        if segment == "." || segment == ".." {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "path must not contain dot segments",
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Ref {
    pub kind: String,
    pub id: Id,
    pub generation: Id,
}

impl Ref {
    pub fn validate_kind(&self, allowed: &[&str]) -> PortalResult<()> {
        if !allowed.contains(&self.kind.as_str()) {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "unexpected ref kind",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Context {
    pub login: Ref,
    pub domain: Ref,
    pub seat: Ref,
    pub attachment_generation: Id,
}

impl Context {
    pub fn validate(&self) -> PortalResult<()> {
        self.login.validate_kind(&["login"])?;
        self.domain.validate_kind(&["domain"])?;
        self.seat.validate_kind(&["seat"])?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindowKey {
    pub window: Ref,
    pub host_generation: Id,
}

impl WindowKey {
    pub fn validate(&self) -> PortalResult<()> {
        self.window.validate_kind(&["window"])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Route {
    pub context: Context,
    pub bus_instance: Id,
    pub frontend: String,
    pub portal_generation: Id,
    pub backend_role_instance: Id,
}

impl Route {
    pub fn validate(&self) -> PortalResult<()> {
        self.context.validate()?;
        validate_unique_name(&self.frontend)
    }

    pub fn same_binding(&self, other: &Route) -> bool {
        self.context == other.context
            && self.bus_instance == other.bus_instance
            && self.frontend == other.frontend
            && self.backend_role_instance == other.backend_role_instance
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RequestKey {
    pub route: Route,
    pub sender: String,
    pub request: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

impl RequestKey {
    pub fn validate(&self, require_session: bool) -> PortalResult<()> {
        self.route.validate()?;
        validate_unique_name(&self.sender)?;
        validate_dbus_path(&self.request)?;
        match &self.session {
            Some(session) => validate_dbus_path(session)?,
            None if require_session => {
                return Err(PortalError::with_detail(
                    Reason::InvalidArgument,
                    "session is required for a session operation",
                ))
            }
            None => {}
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EffectKey {
    pub request: RequestKey,
    pub grant: Id,
}

impl EffectKey {
    pub fn validate(&self) -> PortalResult<()> {
        self.request.validate(false)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureRef {
    pub context: Context,
    pub portal_generation: Id,
    pub frontend: String,
    pub sender: String,
    pub start_request: String,
    pub session: String,
}

impl CaptureRef {
    pub fn validate(&self) -> PortalResult<()> {
        self.context.validate()?;
        validate_unique_name(&self.frontend)?;
        validate_unique_name(&self.sender)?;
        validate_dbus_path(&self.start_request)?;
        validate_dbus_path(&self.session)?;
        Ok(())
    }
}

pub fn validate_unique_name(name: &str) -> PortalResult<()> {
    if !name.starts_with(':')
        || name.len() > MAX_UNIQUE_NAME_BYTES
        || name.len() < 2
        || !name[1..]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "frontend and sender must be D-Bus unique names",
        ));
    }
    Ok(())
}

pub fn validate_dbus_path(path: &str) -> PortalResult<()> {
    if path.is_empty() || path.len() > MAX_DBUS_PATH_BYTES || !path.starts_with('/') {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "object path must be a D-Bus path within 1024 bytes",
        ));
    }
    if path == "/" {
        return Ok(());
    }
    for segment in path.split('/').skip(1) {
        if segment.is_empty()
            || !segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "invalid D-Bus object path segment",
            ));
        }
    }
    Ok(())
}

pub fn validate_label(label: &str) -> PortalResult<()> {
    if label.is_empty() || label.len() > MAX_LABEL_BYTES || label.chars().any(char::is_control) {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "label must be non-empty UTF-8 without control characters",
        ));
    }
    Ok(())
}

pub fn validate_parent_window(parent_window: &str) -> PortalResult<()> {
    if parent_window.is_empty() {
        return Ok(());
    }
    if parent_window.len() > MAX_DBUS_PATH_BYTES {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "parent_window exceeds 1024 bytes",
        ));
    }
    let valid_wayland = parent_window
        .strip_prefix("wayland:")
        .is_some_and(|handle| !handle.is_empty() && handle.bytes().all(|b| b.is_ascii_graphic()));
    let valid_x11 = parent_window
        .strip_prefix("x11:")
        .is_some_and(|xid| !xid.is_empty() && xid.bytes().all(|b| b.is_ascii_hexdigit()));
    if !valid_wayland && !valid_x11 {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "parent_window must be empty, wayland:<handle>, or x11:<xid>",
        ));
    }
    Ok(())
}

pub fn validate_basename(name: &str) -> PortalResult<()> {
    if name.is_empty()
        || name.len() > MAX_BASENAME_BYTES
        || name.contains('\0')
        || name.contains('/')
        || name == "."
        || name == ".."
    {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "basename must be a single safe file name",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Availability<T> {
    Bound { value: T },
    Unavailable { reason: Reason },
}

impl<T> Availability<T> {
    pub fn available(&self) -> Option<&T> {
        match self {
            Availability::Bound { value } => Some(value),
            Availability::Unavailable { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseKind {
    Capture,
    Media,
    InputGate,
    InputTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseProof {
    pub effect: EffectKey,
    pub writer_generation: Id,
    pub resource: Id,
    pub kind: CloseKind,
    pub closed_at_ns: Counter,
}

impl CloseProof {
    pub fn validate_for(
        &self,
        effect: &EffectKey,
        kind: CloseKind,
        resource: &Id,
        writer_generation: Option<&Id>,
    ) -> PortalResult<()> {
        if &self.effect != effect || self.kind != kind || &self.resource != resource {
            return Err(PortalError::with_detail(
                Reason::NotAuthorized,
                "close proof does not belong to the original effect",
            ));
        }
        if let Some(expected) = writer_generation {
            if &self.writer_generation != expected {
                return Err(PortalError::with_detail(
                    Reason::StaleGeneration,
                    "close proof writer generation does not match",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    Still,
    Video,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptKind {
    File,
    Screenshot,
    Video,
    Input,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Screenshot,
    Screencast,
    Input,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptState {
    Preparing,
    Presented,
    Confirmed,
    Cancelled,
    Invalidated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptChoice {
    pub item: Id,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<u32>,
}

impl PromptChoice {
    pub fn validate(&self, kind: PromptKind) -> PortalResult<()> {
        validate_label(&self.label)?;
        match kind {
            PromptKind::File => {
                if self.window.is_some() || self.device.is_some() {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "file choices contain neither window nor device",
                    ));
                }
            }
            PromptKind::Screenshot | PromptKind::Video => {
                if self.window.is_none() || self.device.is_some() {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "capture choices contain exactly one window and no device",
                    ));
                }
                self.window.as_ref().expect("checked").validate()?;
            }
            PromptKind::Input => {
                let window = self.window.as_ref().ok_or_else(|| {
                    PortalError::with_detail(
                        Reason::InvalidArgument,
                        "input choices must name a window",
                    )
                })?;
                window.validate()?;
                match self.device {
                    Some(bit) if bit != 0 && bit.is_power_of_two() && bit & !0b111 == 0 => {}
                    _ => {
                        return Err(PortalError::with_detail(
                            Reason::InvalidArgument,
                            "input choice device must be a single known bit",
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

pub fn validate_choices(kind: PromptKind, choices: &[PromptChoice]) -> PortalResult<()> {
    let mut items = HashSet::new();
    let mut seen_labels = HashSet::new();
    let mut input_window: Option<&WindowKey> = None;
    for choice in choices {
        choice.validate(kind)?;
        if !items.insert(choice.item.clone()) {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "choice item ids must be unique",
            ));
        }
        if !seen_labels.insert(choice.label.clone()) {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "choice labels must be distinguishable",
            ));
        }
        if kind == PromptKind::Input {
            let window = choice.window.as_ref().expect("validated input window");
            match input_window {
                Some(existing) if existing != window => {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "input choices must share the same specified window",
                    ));
                }
                None => input_window = Some(window),
                _ => {}
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Envelope {
    Call {
        id: Id,
        op: String,
        args: Value,
    },
    Reply {
        id: Id,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<Reason>,
    },
    Event {
        topic: String,
        sequence: Counter,
        record: Value,
    },
    Resync {
        topic: String,
        error: Reason,
    },
    Heartbeat,
}

impl Envelope {
    pub fn to_json(&self) -> PortalResult<String> {
        let text =
            serde_json::to_string(self).map_err(|_| PortalError::new(Reason::InvalidArgument))?;
        if text.len() > MAX_MESSAGE_BYTES {
            return Err(PortalError::new(Reason::ResourceLimit));
        }
        Ok(text)
    }

    pub fn parse(text: &str) -> PortalResult<Self> {
        if text.len() > MAX_MESSAGE_BYTES {
            return Err(PortalError::new(Reason::ResourceLimit));
        }
        if has_duplicate_keys(text) {
            return Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "duplicate JSON keys are not allowed",
            ));
        }
        let value: Value = serde_json::from_str(text)
            .map_err(|_| PortalError::with_detail(Reason::InvalidArgument, "malformed JSON"))?;
        let object = value.as_object().ok_or_else(|| {
            PortalError::with_detail(Reason::InvalidArgument, "envelope must be an object")
        })?;
        let kind = object
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| PortalError::with_detail(Reason::InvalidArgument, "missing type"))?;
        match kind {
            "call" => {
                require_fields(object, &["type", "id", "op", "args"])?;
                let id = Id::parse(object["id"].as_str().ok_or_else(|| {
                    PortalError::with_detail(Reason::InvalidArgument, "id must be a string")
                })?)?;
                let op = object["op"].as_str().ok_or_else(|| {
                    PortalError::with_detail(Reason::InvalidArgument, "op must be a string")
                })?;
                if op.is_empty() {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "op must be non-empty",
                    ));
                }
                if !object["args"].is_object() {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "call args must be an object",
                    ));
                }
                Ok(Envelope::Call {
                    id,
                    op: op.to_string(),
                    args: object["args"].clone(),
                })
            }
            "reply" => {
                let id = Id::parse(object["id"].as_str().ok_or_else(|| {
                    PortalError::with_detail(Reason::InvalidArgument, "id must be a string")
                })?)?;
                let has_result = object.contains_key("result");
                let has_error = object.contains_key("error");
                if has_result == has_error {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "reply needs exactly one of result or error",
                    ));
                }
                require_exact_fields(
                    object,
                    if has_result {
                        &["type", "id", "result"]
                    } else {
                        &["type", "id", "error"]
                    },
                )?;
                let result = if has_result {
                    Some(object["result"].clone())
                } else {
                    None
                };
                let error = if has_error {
                    let text = object["error"].as_str().ok_or_else(|| {
                        PortalError::with_detail(Reason::InvalidArgument, "error must be a string")
                    })?;
                    Some(Reason::parse(text).ok_or_else(|| {
                        PortalError::with_detail(Reason::InvalidArgument, "unknown reason")
                    })?)
                } else {
                    None
                };
                Ok(Envelope::Reply { id, result, error })
            }
            "event" => {
                require_exact_fields(object, &["type", "topic", "sequence", "record"])?;
                let topic = object["topic"].as_str().ok_or_else(|| {
                    PortalError::with_detail(Reason::InvalidArgument, "topic must be a string")
                })?;
                let sequence = Counter::parse(object["sequence"].as_str().ok_or_else(|| {
                    PortalError::with_detail(Reason::InvalidArgument, "sequence must be a string")
                })?)?
                .non_zero()?;
                if !object["record"].is_object() {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "event record must be an object",
                    ));
                }
                Ok(Envelope::Event {
                    topic: topic.to_string(),
                    sequence,
                    record: object["record"].clone(),
                })
            }
            "resync" => {
                require_exact_fields(object, &["type", "topic", "error"])?;
                let topic = object["topic"].as_str().ok_or_else(|| {
                    PortalError::with_detail(Reason::InvalidArgument, "topic must be a string")
                })?;
                let error_text = object["error"].as_str().ok_or_else(|| {
                    PortalError::with_detail(Reason::InvalidArgument, "error must be a string")
                })?;
                if error_text != "resync_required" {
                    return Err(PortalError::with_detail(
                        Reason::InvalidArgument,
                        "resync error must be resync_required",
                    ));
                }
                Ok(Envelope::Resync {
                    topic: topic.to_string(),
                    error: Reason::ResyncRequired,
                })
            }
            "heartbeat" => {
                require_exact_fields(object, &["type"])?;
                Ok(Envelope::Heartbeat)
            }
            _ => Err(PortalError::with_detail(
                Reason::InvalidArgument,
                "unknown envelope type",
            )),
        }
    }
}

fn require_fields(object: &serde_json::Map<String, Value>, required: &[&str]) -> PortalResult<()> {
    if required.iter().any(|key| !object.contains_key(*key)) {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "required envelope field is missing",
        ));
    }
    Ok(())
}

fn require_exact_fields(
    object: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> PortalResult<()> {
    if object.len() != allowed.len() || object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "unknown or missing envelope field",
        ));
    }
    Ok(())
}

/// The design rejects duplicate JSON keys; `serde_json` silently keeps the
/// last one, so the raw envelope is checked before deserialization.
pub fn has_duplicate_keys(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    let mut objects: Vec<HashSet<String>> = Vec::new();
    let mut expecting_key: Vec<bool> = Vec::new();
    while index < bytes.len() {
        match bytes[index] {
            b'{' => {
                objects.push(HashSet::new());
                expecting_key.push(true);
                index += 1;
            }
            b'}' => {
                objects.pop();
                expecting_key.pop();
                index += 1;
            }
            b',' => {
                if let Some(last) = expecting_key.last_mut() {
                    *last = true;
                }
                index += 1;
            }
            b':' => {
                if let Some(last) = expecting_key.last_mut() {
                    *last = false;
                }
                index += 1;
            }
            b'"' => {
                let (decoded, next) = read_json_string(bytes, index);
                let key_context =
                    expecting_key.last().copied().unwrap_or(false) && !objects.is_empty();
                if key_context {
                    if let Some(keys) = objects.last_mut() {
                        if !keys.insert(decoded) {
                            return true;
                        }
                    }
                }
                index = next;
            }
            _ => index += 1,
        }
    }
    false
}

fn read_json_string(bytes: &[u8], start: usize) -> (String, usize) {
    let mut out = String::new();
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => return (out, index + 1),
            b'\\' if index + 1 < bytes.len() => {
                let escaped = bytes[index + 1];
                match escaped {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' if index + 6 <= bytes.len() => {
                        let hex = std::str::from_utf8(&bytes[index + 2..index + 6]).unwrap_or("");
                        if let Ok(code) = u16::from_str_radix(hex, 16) {
                            if let Some(ch) = char::from_u32(code as u32) {
                                out.push(ch);
                            }
                        }
                        index += 4;
                    }
                    _ => out.push(escaped as char),
                }
                index += 2;
            }
            _ => {
                if let Some(ch) = text_char(bytes, index) {
                    out.push(ch);
                    index += ch.len_utf8();
                } else {
                    index += 1;
                }
            }
        }
    }
    (out, index)
}

fn text_char(bytes: &[u8], index: usize) -> Option<char> {
    std::str::from_utf8(&bytes[index..])
        .ok()
        .and_then(|text| text.chars().next())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NegotiatedSchema {
    pub schema: String,
    pub major: u16,
    pub minor: u16,
}

pub fn negotiate(args: &Value) -> PortalResult<NegotiatedSchema> {
    let object = args.as_object().ok_or_else(|| {
        PortalError::with_detail(Reason::InvalidArgument, "args must be an object")
    })?;
    if object.len() != 3
        || !object.contains_key("schema")
        || !object.contains_key("major")
        || !object.contains_key("minor")
    {
        return Err(PortalError::with_detail(
            Reason::InvalidArgument,
            "negotiate args must be schema, major, minor",
        ));
    }
    let schema = object["schema"].as_str().ok_or_else(|| {
        PortalError::with_detail(Reason::InvalidArgument, "schema must be a string")
    })?;
    let major = object["major"].as_u64().ok_or_else(|| {
        PortalError::with_detail(Reason::InvalidArgument, "major must be an integer")
    })?;
    let minor = object["minor"].as_u64().ok_or_else(|| {
        PortalError::with_detail(Reason::InvalidArgument, "minor must be an integer")
    })?;
    if schema != PORTAL_EFFECTS_SCHEMA
        || major != PORTAL_EFFECTS_MAJOR as u64
        || minor != PORTAL_EFFECTS_MINOR as u64
    {
        return Err(PortalError::new(Reason::ProtocolMismatch));
    }
    Ok(NegotiatedSchema {
        schema: schema.to_string(),
        major: major as u16,
        minor: minor as u16,
    })
}
