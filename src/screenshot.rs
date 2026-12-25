//! One-shot Screenshot flow (C-17, C-36, C-37, AC-30).

use std::os::fd::OwnedFd;
use std::sync::Arc;

use async_trait::async_trait;

use crate::backend::{
    validate_consumed_choices, PortalBackend, PromptOutcome, RequestGate, StandardCall,
    StandardOutcome, StandardResults,
};
use crate::protocol::{
    validate_label, EffectKind, Id, PortalError, PortalResult, PromptChoice, PromptKind,
    SourceKind, WindowKey,
};
use crate::world::{StillStore, StreamNode, World};

const SCREENSHOT_TARGET_WINDOW: u32 = 2;

impl PortalBackend {
    pub async fn take_screenshot(
        &self,
        call: StandardCall,
        gate: Arc<RequestGate>,
    ) -> StandardOutcome {
        if let Some(options) = call.options.as_object() {
            if let Some(target) = options.get("target") {
                let target = match target.as_u64() {
                    Some(target) => target,
                    None => return StandardOutcome::failed(),
                };
                if target != SCREENSHOT_TARGET_WINDOW as u64 {
                    // Full screen, area and active-window targets are not
                    // open in this profile and must not widen a window.
                    return StandardOutcome::failed();
                }
            }
        } else {
            return StandardOutcome::failed();
        }
        let bound = match self.bind_call(&call).await {
            Ok(bound) => bound,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let sources = match self
            .world
            .host
            .read_portal_sources(&bound.route, &bound.origin, SourceKind::Screenshot)
            .await
        {
            Ok(sources) => sources,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let choices = match source_choices(&sources.windows) {
            Ok(choices) => choices,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let outcome = self
            .run_prompt(
                &gate,
                &bound.origin,
                PromptKind::Screenshot,
                choices.clone(),
                None,
            )
            .await;
        let (consent, deadline_ns) = match outcome {
            PromptOutcome::Confirmed {
                consent,
                deadline_ns,
                ..
            } => (consent, deadline_ns),
            PromptOutcome::Cancelled => return StandardOutcome::cancelled(),
            PromptOutcome::Closed => return StandardOutcome::Closed,
            PromptOutcome::Failed(error) => return StandardOutcome::failed_from(error),
        };
        if gate.is_closed() {
            return StandardOutcome::Closed;
        }
        if consent.items.len() != 1 {
            return StandardOutcome::failed();
        }
        let selected_item = &consent.items[0];
        let selected_choice = match choices.iter().find(|choice| &choice.item == selected_item) {
            Some(choice) => choice.clone(),
            None => return StandardOutcome::failed(),
        };
        let selected_window = match &selected_choice.window {
            Some(window) => window.clone(),
            None => return StandardOutcome::failed(),
        };
        let consumed = match self
            .world
            .authority
            .consume_portal_consent(
                &bound.origin,
                &consent.consent,
                PromptKind::Screenshot,
                &consent.revision,
                &consent.items,
            )
            .await
        {
            Ok(consumed) => consumed,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if consumed.expires_at_ns.get() <= self.world.now_ns()
            || validate_consumed_choices(&consumed.choices, &choices, &consent.items).is_err()
        {
            return StandardOutcome::failed();
        }
        if let Err(error) = self.recheck_origin(&bound).await {
            return StandardOutcome::failed_from(error);
        }
        if let Err(error) = self.recheck_parent(&bound).await {
            return StandardOutcome::failed_from(error);
        }
        let current_sources = match self
            .world
            .host
            .read_portal_sources(&bound.route, &bound.origin, SourceKind::Screenshot)
            .await
        {
            Ok(sources) => sources,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if !current_sources
            .windows
            .iter()
            .any(|window| window.key == selected_window)
        {
            return StandardOutcome::failed();
        }
        if gate.is_closed() {
            return StandardOutcome::Closed;
        }
        let (effect, facts) = match self.bind_effect(&bound, EffectKind::Still).await {
            Ok(bound_effect) => bound_effect,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let start = match self
            .world
            .host
            .start_portal_capture(
                &bound.route,
                &crate::world::StartCaptureRequest {
                    effect: effect.clone(),
                    origin: bound.origin.clone(),
                    kind: EffectKind::Still,
                    consent: consent.consent.clone(),
                    revision: consent.revision,
                    items: consent.items.clone(),
                    windows: vec![selected_window.clone()],
                    expires_at_ns: crate::protocol::Counter::new(
                        consumed
                            .expires_at_ns
                            .get()
                            .min(facts.expires_at_ns.get())
                            .min(deadline_ns),
                    ),
                },
            )
            .await
        {
            Ok(start) => start,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if start.expires_at_ns.get() <= self.world.now_ns() {
            self.cleanup_still_capture(&bound, &effect, &start.capture)
                .await;
            return StandardOutcome::failed();
        }
        if gate.is_closed() {
            self.cleanup_still_capture(&bound, &effect, &start.capture)
                .await;
            return StandardOutcome::Closed;
        }
        let image = match self
            .world
            .host
            .take_portal_still(&bound.route, &effect, &start.capture)
            .await
        {
            Ok(image) => image,
            Err(error) => {
                self.cleanup_still_capture(&bound, &effect, &start.capture)
                    .await;
                return StandardOutcome::failed_from(error);
            }
        };
        if gate.is_closed() {
            drop(image);
            self.cleanup_still_capture(&bound, &effect, &start.capture)
                .await;
            return StandardOutcome::Closed;
        }
        let uri = match self.world.stills.store(image).await {
            Ok(uri) => uri,
            Err(error) => {
                self.cleanup_still_capture(&bound, &effect, &start.capture)
                    .await;
                return StandardOutcome::failed_from(error);
            }
        };
        if gate.is_closed() || self.recheck_origin(&bound).await.is_err() {
            self.world.stills.discard(&uri).await;
            self.cleanup_still_capture(&bound, &effect, &start.capture)
                .await;
            return if gate.is_closed() {
                StandardOutcome::Closed
            } else {
                StandardOutcome::failed()
            };
        }
        self.cleanup_still_capture(&bound, &effect, &start.capture)
            .await;
        StandardOutcome::ok(StandardResults::new().text("uri", uri))
    }

    async fn cleanup_still_capture(
        &self,
        bound: &crate::backend::BoundCall,
        effect: &crate::protocol::EffectKey,
        capture: &Id,
    ) {
        let _ = self
            .world
            .host
            .stop_portal_capture(&bound.route, effect, capture)
            .await;
    }
}

pub fn source_choices(windows: &[crate::world::SourceWindow]) -> PortalResult<Vec<PromptChoice>> {
    source_choices_for(PromptKind::Screenshot, windows)
}

pub fn source_choices_for(
    kind: PromptKind,
    windows: &[crate::world::SourceWindow],
) -> PortalResult<Vec<PromptChoice>> {
    let mut choices = Vec::with_capacity(windows.len());
    let mut labels = std::collections::HashSet::new();
    for window in windows {
        validate_label(&window.label)?;
        let mut label = window.label.clone();
        let mut suffix = 2usize;
        while !labels.insert(label.clone()) {
            label = format!("{} ({suffix})", window.label);
            suffix += 1;
        }
        choices.push(PromptChoice {
            item: Id::new_random(),
            label,
            window: Some(window.key.clone()),
            device: None,
        });
    }
    crate::protocol::validate_choices(kind, &choices)?;
    Ok(choices)
}

pub fn window_for_choice(choice: &PromptChoice) -> PortalResult<WindowKey> {
    choice.window.clone().ok_or_else(|| {
        PortalError::with_detail(crate::protocol::Reason::InvalidArgument, "no window")
    })
}

pub struct SystemStillStore {
    directory: std::path::PathBuf,
}

impl SystemStillStore {
    pub fn new(directory: std::path::PathBuf) -> Self {
        Self { directory }
    }

    pub fn from_runtime_dir() -> Self {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
        Self {
            directory: base.join("luwe-portal").join("screenshots"),
        }
    }
}

#[async_trait]
impl StillStore for SystemStillStore {
    async fn store(&self, image: OwnedFd) -> PortalResult<String> {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;
        let directory = self.directory.clone();
        let name = format!("screenshot-{}.png", Id::new_random());
        let path = directory.join(&name);
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&directory)
                .map_err(|_| PortalError::new(crate::protocol::Reason::NotAvailable))?;
            let mut source = std::fs::File::from(image);
            let mut data = Vec::new();
            source
                .read_to_end(&mut data)
                .map_err(|_| PortalError::new(crate::protocol::Reason::NotAvailable))?;
            let mut target = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .map_err(|_| PortalError::new(crate::protocol::Reason::ResourceLimit))?;
            use std::io::Write;
            target
                .write_all(&data)
                .map_err(|_| PortalError::new(crate::protocol::Reason::ResourceLimit))?;
            Ok(path)
        })
        .await
        .map_err(|_| PortalError::new(crate::protocol::Reason::NotAvailable))?
        .and_then(|path| crate::files::file_uri(&path))
    }

    async fn discard(&self, uri: &str) {
        if let Some(path) = uri.strip_prefix("file://") {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub fn production_world(
    authority: Arc<dyn crate::world::Authority>,
    frontend: Arc<dyn crate::world::FrontendAccess>,
    host: Arc<dyn crate::world::HostAccess>,
    media: Arc<dyn crate::world::MediaAccess>,
) -> Arc<World> {
    Arc::new(World {
        authority,
        frontend,
        host,
        media,
        files: Arc::new(crate::files::OsFileProvider),
        stills: Arc::new(SystemStillStore::from_runtime_dir()),
        clock: Arc::new(crate::world::SystemClock),
        prompt_poll: std::time::Duration::from_millis(50),
    })
}

pub fn stream_out(streams: &[StreamNode]) -> Vec<crate::backend::StreamOut> {
    streams
        .iter()
        .map(|stream| crate::backend::StreamOut {
            node: stream.node,
            source_type: 2,
        })
        .collect()
}
