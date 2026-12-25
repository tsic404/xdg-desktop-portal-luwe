//! ScreenCast backend flow: standard source selection, Start handoff,
//! OpenPipeWireRemote delivery, revocation and C-221 close readback.

use std::collections::{HashMap, HashSet};
use std::os::fd::OwnedFd;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::backend::{
    option_bool, option_u64, validate_consumed_choices, BoundCall, DeliveryResult, EffectClass,
    EffectRecord, Flow, InputGrant, Lifecycle, OpenDelivery, PortalBackend, PromptOutcome,
    RequestGate, ScreencastSelection, StandardCall, StandardOutcome, StandardResults,
};
use crate::protocol::{
    Counter, EffectKey, EffectKind, Id, PortalError, PortalResult, PromptKind, Reason, SourceKind,
    WindowKey,
};
use crate::world::{EffectFacts, RecordingFacts, StartCaptureRequest, StreamNode};

pub const SCREENCAST_SOURCE_WINDOW: u32 = 2;
pub const SCREENCAST_CURSOR_HIDDEN: u32 = 1;

#[derive(Debug, Deserialize)]
struct OpenRemoteArgs {
    effect: EffectKey,
    open_id: Id,
}

#[derive(Debug, Deserialize)]
struct ReportDeliveryArgs {
    effect: EffectKey,
    media: Id,
    open_id: Id,
    result: DeliveryResult,
}

#[derive(Debug, Deserialize)]
struct ReadVideoClassArgs {
    effect: EffectKey,
    media: Id,
}

#[derive(Debug, Deserialize)]
struct ReadDeliveryArgs {
    effect: EffectKey,
    media: Id,
    open_id: Id,
}

pub(crate) struct VideoConsent {
    pub window: WindowKey,
    pub consent: crate::world::PromptConsent,
    pub expires_at_ns: u64,
    pub deadline_ns: u64,
}

pub(crate) struct CapturePrepared {
    pub effect: EffectKey,
    pub facts: EffectFacts,
    pub capture: Id,
    pub media: Id,
    pub streams: Vec<StreamNode>,
    pub expires_at_ns: u64,
}

impl PortalBackend {
    pub async fn select_sources(
        &self,
        call: StandardCall,
        gate: Arc<RequestGate>,
    ) -> StandardOutcome {
        let _ = gate;
        let options = match call.options.as_object() {
            Some(options) => options.clone(),
            None => return StandardOutcome::failed(),
        };
        let types = match option_u64(&options, "types", 1) {
            Ok(types) => types,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if types != SCREENCAST_SOURCE_WINDOW as u64 {
            // MONITOR and VIRTUAL are not advertised; a missing `types`
            // defaults to MONITOR and therefore cannot be honoured either.
            return StandardOutcome::failed();
        }
        let multiple = match option_bool(&options, "multiple", false) {
            Ok(multiple) => multiple,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if multiple {
            return StandardOutcome::failed();
        }
        let cursor_mode = match option_u64(&options, "cursor_mode", SCREENCAST_CURSOR_HIDDEN as u64)
        {
            Ok(cursor_mode) => cursor_mode,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let persist_mode = match option_u64(&options, "persist_mode", 0) {
            Ok(persist_mode) => persist_mode,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if persist_mode != 0 {
            return StandardOutcome::failed();
        }
        let (bound, _session) = match self.bind_session_call(&call, true).await {
            Ok(result) => result,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if cursor_mode != SCREENCAST_CURSOR_HIDDEN as u64 {
            if let Some(session) = &call.session {
                if let Some(stored) = self.state.lock().await.sessions.get_mut(session) {
                    stored.closed = true;
                }
            }
            return StandardOutcome::failed();
        }
        let Some(session_handle) = call.session.clone() else {
            return StandardOutcome::failed();
        };
        let mut state = self.state.lock().await;
        let Some(stored) = state.sessions.get_mut(&session_handle) else {
            return StandardOutcome::failed();
        };
        if stored.closed || stored.active_effect.is_some() {
            return StandardOutcome::failed();
        }
        if stored.kind == crate::backend::Interface::ScreenCast
            && stored.routes.get(&crate::backend::Interface::ScreenCast) != Some(&bound.route)
        {
            return StandardOutcome::failed();
        }
        stored.selection = Some(ScreencastSelection {
            types: types as u32,
            multiple: false,
            cursor_mode: cursor_mode as u32,
            persist_mode: persist_mode as u32,
        });
        StandardOutcome::ok(StandardResults::new())
    }

    pub(crate) async fn confirm_video(
        &self,
        bound: &BoundCall,
        gate: &Arc<RequestGate>,
    ) -> Flow<VideoConsent> {
        let sources = match self
            .world
            .host
            .read_portal_sources(&bound.route, &bound.origin, SourceKind::Screencast)
            .await
        {
            Ok(sources) => sources,
            Err(error) => return Flow::Failed(error),
        };
        let choices =
            match crate::screenshot::source_choices_for(PromptKind::Video, &sources.windows) {
                Ok(choices) => choices,
                Err(error) => return Flow::Failed(error),
            };
        let outcome = self
            .run_prompt(
                gate,
                &bound.origin,
                PromptKind::Video,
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
            PromptOutcome::Cancelled => return Flow::Cancelled,
            PromptOutcome::Closed => return Flow::Closed,
            PromptOutcome::Failed(error) => return Flow::Failed(error),
        };
        if gate.is_closed() {
            return Flow::Closed;
        }
        if consent.items.len() != 1 {
            return Flow::Failed(PortalError::with_detail(
                Reason::InvalidArgument,
                "single-window ScreenCast needs exactly one confirmed window",
            ));
        }
        let Some(choice) = choices
            .iter()
            .find(|choice| choice.item == consent.items[0])
        else {
            return Flow::Failed(PortalError::new(Reason::NotAuthorized));
        };
        let Some(window) = choice.window.clone() else {
            return Flow::Failed(PortalError::new(Reason::InvalidArgument));
        };
        let consumed = match self
            .world
            .authority
            .consume_portal_consent(
                &bound.origin,
                &consent.consent,
                PromptKind::Video,
                &consent.revision,
                &consent.items,
            )
            .await
        {
            Ok(consumed) => consumed,
            Err(error) => return Flow::Failed(error),
        };
        if consumed.expires_at_ns.get() <= self.world.now_ns()
            || validate_consumed_choices(&consumed.choices, &choices, &consent.items).is_err()
        {
            return Flow::Failed(PortalError::new(Reason::NotAuthorized));
        }
        if self.recheck_origin(bound).await.is_err() {
            return Flow::Failed(PortalError::new(Reason::Revoked));
        }
        if self.recheck_parent(bound).await.is_err() {
            return Flow::Failed(PortalError::new(Reason::NotAvailable));
        }
        let current = match self
            .world
            .host
            .read_portal_sources(&bound.route, &bound.origin, SourceKind::Screencast)
            .await
        {
            Ok(current) => current,
            Err(error) => return Flow::Failed(error),
        };
        if !current.windows.iter().any(|source| source.key == window) {
            return Flow::Failed(PortalError::new(Reason::NotAvailable));
        }
        Flow::Done(VideoConsent {
            window,
            consent,
            expires_at_ns: consumed.expires_at_ns.get(),
            deadline_ns,
        })
    }

    pub(crate) async fn establish_video_capture(
        &self,
        bound: &BoundCall,
        video: &VideoConsent,
    ) -> PortalResult<CapturePrepared> {
        let (effect, facts) = self.bind_effect(bound, EffectKind::Video).await?;
        let deadline = video
            .expires_at_ns
            .min(facts.expires_at_ns.get())
            .min(video.deadline_ns);
        let started = self
            .world
            .host
            .start_portal_capture(
                &bound.route,
                &StartCaptureRequest {
                    effect: effect.clone(),
                    origin: bound.origin.clone(),
                    kind: EffectKind::Video,
                    consent: video.consent.consent.clone(),
                    revision: video.consent.revision,
                    items: video.consent.items.clone(),
                    windows: vec![video.window.clone()],
                    expires_at_ns: Counter::new(deadline),
                },
            )
            .await?;
        if started.expires_at_ns.get() <= self.world.now_ns() {
            let _ = self
                .world
                .host
                .stop_portal_capture(&bound.route, &effect, &started.capture)
                .await;
            return Err(PortalError::new(Reason::RequestExpired));
        }
        let prepared = match self
            .world
            .media
            .prepare_portal_video(&bound.route, &effect, &bound.origin, &started.capture)
            .await
        {
            Ok(prepared) => prepared,
            Err(error) => {
                let _ = self
                    .world
                    .host
                    .stop_portal_capture(&bound.route, &effect, &started.capture)
                    .await;
                return Err(error);
            }
        };
        let valid_streams = prepared.streams.len() == 1
            && prepared.streams[0].node != 0
            && prepared.streams[0].window == video.window;
        if !valid_streams {
            let _ = self
                .world
                .host
                .stop_portal_capture(&bound.route, &effect, &started.capture)
                .await;
            return Err(PortalError::with_detail(
                Reason::NotAuthorized,
                "media prepared a node outside the confirmed window",
            ));
        }
        let expires_at_ns = deadline
            .min(prepared.expires_at_ns.get())
            .min(started.expires_at_ns.get());
        if expires_at_ns <= self.world.now_ns() {
            let _ = self
                .world
                .host
                .stop_portal_capture(&bound.route, &effect, &started.capture)
                .await;
            return Err(PortalError::new(Reason::RequestExpired));
        }
        Ok(CapturePrepared {
            effect,
            facts,
            capture: started.capture,
            media: prepared.media,
            streams: prepared.streams,
            expires_at_ns,
        })
    }

    /// Activates an already prepared capture only after its class
    /// prerequisites and frontend binding hold at the activation point.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn activate_video(
        &self,
        bound: &BoundCall,
        class: EffectClass,
        recording: Option<RecordingFacts>,
        video: &VideoConsent,
        prepared: &CapturePrepared,
        capture_route: crate::protocol::Route,
        input: Option<InputGrant>,
        session_handle: Option<String>,
    ) -> PortalResult<Vec<StreamNode>> {
        if let Err(error) = self.recheck_origin(bound).await {
            self.abort_video(
                &bound.route,
                &prepared.effect,
                &prepared.capture,
                &prepared.media,
            )
            .await;
            return Err(error);
        }
        if let Err(error) = self.recheck_parent(bound).await {
            self.abort_video(
                &bound.route,
                &prepared.effect,
                &prepared.capture,
                &prepared.media,
            )
            .await;
            return Err(error);
        }
        match class {
            EffectClass::LocalRecording => {
                let facts = recording.as_ref().ok_or_else(|| {
                    PortalError::with_detail(Reason::NotAuthorized, "local recording has no facts")
                })?;
                let current = self
                    .world
                    .authority
                    .check_portal_recording(&bound.origin, &facts.recorder_generation)
                    .await?;
                if current.recorder_generation != facts.recorder_generation
                    || current.shell_role_instance != facts.shell_role_instance
                {
                    let _ = self
                        .world
                        .host
                        .stop_portal_capture(&bound.route, &prepared.effect, &prepared.capture)
                        .await;
                    return Err(PortalError::new(Reason::StaleGeneration));
                }
            }
            EffectClass::AppShare => {
                if !self.has_active_indicator(&bound.context).await {
                    let _ = self
                        .world
                        .host
                        .stop_portal_capture(&bound.route, &prepared.effect, &prepared.capture)
                        .await;
                    return Err(PortalError::new(Reason::NotReady));
                }
            }
        }
        if let Err(error) = self
            .world
            .frontend
            .bind_portal_video(&bound.route, &prepared.effect, &prepared.media)
            .await
        {
            self.abort_video(
                &bound.route,
                &prepared.effect,
                &prepared.capture,
                &prepared.media,
            )
            .await;
            return Err(error);
        }
        if let Err(error) = self
            .world
            .media
            .enable_portal_video(
                &bound.route,
                &prepared.effect,
                &prepared.media,
                input.as_ref().map(|grant| &grant.source),
            )
            .await
        {
            self.abort_video(
                &bound.route,
                &prepared.effect,
                &prepared.capture,
                &prepared.media,
            )
            .await;
            return Err(error);
        }
        let view_only = input.is_none();
        let input_required = input.is_some();
        let expires_at_ns = prepared.expires_at_ns.min(video.expires_at_ns).min(
            input
                .as_ref()
                .map(|grant| grant.expires_at_ns)
                .unwrap_or(u64::MAX),
        );
        if expires_at_ns <= self.world.now_ns() {
            self.abort_video(
                &bound.route,
                &prepared.effect,
                &prepared.capture,
                &prepared.media,
            )
            .await;
            return Err(PortalError::new(Reason::RequestExpired));
        }
        let record = EffectRecord {
            effect: prepared.effect.clone(),
            origin: bound.origin.clone(),
            context: bound.context.clone(),
            request_route: bound.route.clone(),
            capture_route,
            session: bound.request.session.clone(),
            app_label: bound.app_label.clone(),
            capture: Some(prepared.capture.clone()),
            media: Some(prepared.media.clone()),
            class,
            recording,
            streams: prepared.streams.clone(),
            windows: vec![video.window.clone()],
            view_only,
            input_required,
            input,
            share: None,
            lifecycle: Lifecycle::Prepared,
            host_generation: Some(prepared.facts.host_generation.clone()),
            media_generation: prepared.facts.media_generation.clone(),
            capture_proof: None,
            media_proof: None,
            input_gate_proof: None,
            input_target_proof: None,
            first_frame: None,
            layout_revision: None,
            expires_at_ns,
            opens: HashMap::new(),
            sent_open: None,
            eis_issued: false,
            revoked: false,
        };
        {
            let mut state = self.state.lock().await;
            if state.effects.contains_key(&prepared.effect.grant) {
                return Err(PortalError::new(Reason::Conflict));
            }
            state
                .effects
                .insert(prepared.effect.grant.clone(), record.clone());
            if class == EffectClass::AppShare {
                let share = state.shares.register_effect(
                    &record.context,
                    &record.effect.grant,
                    &record.app_label,
                    record.view_only,
                    record.input_required,
                );
                if let Some(stored) = state.effects.get_mut(&record.effect.grant) {
                    stored.share = Some(share);
                }
            }
            if let Some(session_handle) = &session_handle {
                if let Some(session) = state.sessions.get_mut(session_handle) {
                    session.active_effect = Some(prepared.effect.grant.clone());
                }
            }
        }
        self.refresh_effect(&prepared.effect.grant).await;
        Ok(prepared.streams.clone())
    }

    pub(crate) async fn abort_video(
        &self,
        route: &crate::protocol::Route,
        effect: &EffectKey,
        capture: &Id,
        media: &Id,
    ) {
        let _ = self
            .world
            .host
            .stop_portal_capture(route, effect, capture)
            .await;
        let _ = self
            .world
            .media
            .stop_portal_video(route, effect, media)
            .await;
    }

    pub async fn start_screencast(
        &self,
        call: StandardCall,
        gate: Arc<RequestGate>,
    ) -> StandardOutcome {
        let (bound, session) = match self.bind_session_call(&call, false).await {
            Ok(result) => result,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if session.kind != crate::backend::Interface::ScreenCast {
            return StandardOutcome::failed();
        }
        let Some(selection) = session.selection.clone() else {
            return StandardOutcome::failed();
        };
        if selection.types != SCREENCAST_SOURCE_WINDOW || selection.multiple {
            return StandardOutcome::failed();
        }
        let (class, recording) = match self.classify_start(&bound).await {
            Ok(class) => class,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if class == EffectClass::AppShare && !self.has_active_indicator(&bound.context).await {
            return StandardOutcome::failed();
        }
        let video = match self.confirm_video(&bound, &gate).await {
            Flow::Done(video) => video,
            other => return other.into_standard(),
        };
        if gate.is_closed() {
            return StandardOutcome::Closed;
        }
        let prepared = match self.establish_video_capture(&bound, &video).await {
            Ok(prepared) => prepared,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if gate.is_closed() {
            self.abort_video(
                &bound.route,
                &prepared.effect,
                &prepared.capture,
                &prepared.media,
            )
            .await;
            return StandardOutcome::Closed;
        }
        let streams = match self
            .activate_video(
                &bound,
                class,
                recording,
                &video,
                &prepared,
                bound.route.clone(),
                None,
                call.session.clone(),
            )
            .await
        {
            Ok(streams) => streams,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        StandardOutcome::ok(
            StandardResults::new()
                .u32("persist_mode", 0)
                .streams("streams", crate::screenshot::stream_out(&streams)),
        )
    }

    pub(crate) async fn classify_start(
        &self,
        bound: &BoundCall,
    ) -> PortalResult<(EffectClass, Option<RecordingFacts>)> {
        match &bound.recording {
            Some(arm) => {
                let facts = self
                    .world
                    .authority
                    .check_portal_recording(&bound.origin, &arm.recorder_generation)
                    .await?;
                if facts.recorder_generation != arm.recorder_generation {
                    return Err(PortalError::with_detail(
                        Reason::StaleGeneration,
                        "recorder generation changed",
                    ));
                }
                Ok((EffectClass::LocalRecording, Some(facts)))
            }
            None => Ok((EffectClass::AppShare, None)),
        }
    }

    async fn lookup_effect(&self, effect: &EffectKey) -> PortalResult<EffectRecord> {
        effect.validate()?;
        let state = self.state.lock().await;
        let record = state
            .effects
            .get(&effect.grant)
            .cloned()
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        if &record.effect != effect {
            return Err(PortalError::new(Reason::NotAvailable));
        }
        Ok(record)
    }

    async fn verify_frontend_peer(
        &self,
        peer: &crate::private::PeerLink,
        record: &EffectRecord,
    ) -> PortalResult<()> {
        let peers = self
            .world
            .authority
            .read_portal_peers(&record.context)
            .await?;
        let frontend = peers
            .frontends
            .iter()
            .find(|frontend| frontend.route == record.capture_route)
            .ok_or_else(|| PortalError::new(Reason::NotAuthorized))?;
        let checked = self
            .world
            .authority
            .check_portal_peer(
                &record.context,
                "frontend",
                Some(&frontend.control.generation),
                Some(&record.capture_route),
                peer.pidfd_dup()?,
            )
            .await?;
        if checked.context != record.context
            || checked.endpoint_generation != frontend.control.generation
            || checked.role != "frontend"
        {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        Ok(())
    }

    async fn verify_media_peer(
        &self,
        peer: &crate::private::PeerLink,
        record: &EffectRecord,
    ) -> PortalResult<()> {
        let peers = self
            .world
            .authority
            .read_portal_peers(&record.context)
            .await?;
        let media = peers
            .media
            .available()
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        let checked = self
            .world
            .authority
            .check_portal_peer(
                &record.context,
                "media",
                Some(&media.generation),
                Some(&record.request_route),
                peer.pidfd_dup()?,
            )
            .await?;
        if checked.context != record.context
            || checked.endpoint_generation != media.generation
            || checked.role != "media"
        {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        Ok(())
    }

    async fn open_remote(
        &self,
        effect: &EffectKey,
        open_id: Id,
    ) -> PortalResult<(Value, Vec<OwnedFd>)> {
        let record = self.lookup_effect(effect).await?;
        let media = record
            .media
            .clone()
            .ok_or_else(|| PortalError::new(Reason::NotReady))?;
        if record.revoked || record.expires_at_ns <= self.world.now_ns() {
            return Err(PortalError::new(Reason::Revoked));
        }
        {
            let state = self.state.lock().await;
            let stored = state
                .effects
                .get(&effect.grant)
                .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
            if stored.opens.contains_key(&open_id) {
                return Err(PortalError::new(Reason::Conflict));
            }
            if stored.is_local_recording()
                && (stored.sent_open.is_some()
                    || stored
                        .opens
                        .values()
                        .any(|delivery| delivery.result != Some(DeliveryResult::Aborted)))
            {
                return Err(PortalError::new(Reason::Conflict));
            }
        }
        let issued = self
            .world
            .media
            .issue_portal_remote(&record.request_route, effect, &media, &open_id)
            .await?;
        if issued.media != media
            || issued.open_id != open_id
            || issued.handle_kind != "portal_video_connection"
        {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        let mut state = self.state.lock().await;
        let Some(stored) = state.effects.get_mut(&effect.grant) else {
            return Err(PortalError::new(Reason::NotAvailable));
        };
        if stored.revoked {
            return Err(PortalError::new(Reason::Revoked));
        }
        stored.opens.insert(
            open_id.clone(),
            OpenDelivery {
                media: media.clone(),
                result: None,
                stream_ids: stored.streams.iter().map(|stream| stream.node).collect(),
                remote_cookie: None,
                expires_at_ns: Some(stored.expires_at_ns),
            },
        );
        Ok((
            json!({
                "media": media,
                "open_id": open_id,
                "handle_kind": "portal_video_connection",
            }),
            vec![issued.fd],
        ))
    }

    async fn report_delivery(
        &self,
        effect: &EffectKey,
        media: Id,
        open_id: Id,
        result: DeliveryResult,
    ) -> PortalResult<()> {
        let record = self.lookup_effect(effect).await?;
        if record.media.as_ref() != Some(&media)
            || record.revoked
            || record.expires_at_ns <= self.world.now_ns()
        {
            return Err(PortalError::new(Reason::Revoked));
        }
        {
            let state = self.state.lock().await;
            let stored = state
                .effects
                .get(&effect.grant)
                .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
            let delivery = stored
                .opens
                .get(&open_id)
                .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
            match delivery.result {
                Some(previous) if previous == result => return Ok(()),
                Some(_) => return Err(PortalError::new(Reason::Conflict)),
                None => {}
            }
        }
        if result == DeliveryResult::Aborted {
            {
                let mut state = self.state.lock().await;
                if let Some(delivery) = state
                    .effects
                    .get_mut(&effect.grant)
                    .and_then(|record| record.opens.get_mut(&open_id))
                {
                    delivery.result = Some(DeliveryResult::Aborted);
                }
            }
            let _ = self
                .world
                .media
                .close_portal_remote(&record.request_route, effect, &media, &open_id)
                .await;
            return Ok(());
        }
        let remote = match self
            .world
            .media
            .read_portal_remote(&record.request_route, effect, &media, &open_id)
            .await
        {
            Ok(remote) => remote,
            Err(error) => {
                let _ = self.seal_undelivered_open(effect, &open_id).await;
                let _ = self
                    .world
                    .media
                    .close_portal_remote(&record.request_route, effect, &media, &open_id)
                    .await;
                return Err(error);
            }
        };
        let approved: HashSet<u32> = record.streams.iter().map(|stream| stream.node).collect();
        let remote_set: HashSet<u32> = remote.stream_ids.iter().copied().collect();
        let valid = remote.open_id == open_id
            && remote.remote_cookie.get() > 0
            && remote.expires_at_ns.get() > self.world.now_ns()
            && remote_set == approved
            && remote.stream_ids.len() == remote_set.len();
        if !valid {
            let _ = self.seal_undelivered_open(effect, &open_id).await;
            let _ = self
                .world
                .media
                .close_portal_remote(&record.request_route, effect, &media, &open_id)
                .await;
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        {
            let mut state = self.state.lock().await;
            if let Some(stored) = state.effects.get_mut(&effect.grant) {
                if stored.is_local_recording() && stored.sent_open.is_some() {
                    return Err(PortalError::new(Reason::Conflict));
                }
                if let Some(delivery) = stored.opens.get_mut(&open_id) {
                    delivery.result = Some(DeliveryResult::Sent);
                    delivery.stream_ids = remote.stream_ids.clone();
                    delivery.remote_cookie = Some(remote.remote_cookie);
                    delivery.expires_at_ns = Some(remote.expires_at_ns.get());
                }
                stored.sent_open = Some(open_id.clone());
                if stored.expires_at_ns > remote.expires_at_ns.get() {
                    stored.expires_at_ns = remote.expires_at_ns.get();
                }
            }
        }
        self.refresh_effect(&effect.grant).await;
        Ok(())
    }

    async fn seal_undelivered_open(&self, effect: &EffectKey, open_id: &Id) -> PortalResult<()> {
        let mut state = self.state.lock().await;
        if let Some(delivery) = state
            .effects
            .get_mut(&effect.grant)
            .and_then(|record| record.opens.get_mut(open_id))
        {
            delivery.result = Some(DeliveryResult::Aborted);
        }
        Ok(())
    }

    async fn read_video_class(&self, effect: &EffectKey, media: &Id) -> PortalResult<Value> {
        let record = self.lookup_effect(effect).await?;
        if record.media.as_ref() != Some(media) {
            return Err(PortalError::new(Reason::NotAvailable));
        }
        let class = match record.class {
            EffectClass::LocalRecording => "local_recording",
            EffectClass::AppShare => "app_share",
        };
        let mut ready = false;
        if record.expires_at_ns > self.world.now_ns() {
            match record.class {
                EffectClass::LocalRecording => {
                    if let Some(facts) = &record.recording {
                        ready = matches!(
                            self.world
                                .authority
                                .check_portal_recording(&record.origin, &facts.recorder_generation)
                                .await,
                            Ok(current)
                                if current.recorder_generation == facts.recorder_generation
                                    && current.shell_role_instance == facts.shell_role_instance
                        );
                    }
                }
                EffectClass::AppShare => {
                    ready = self.has_active_indicator(&record.context).await
                        && (!record.input_required || record.input.is_some());
                }
            }
        }
        if !ready && !record.revoked {
            let _ = self.seal_effect(&effect.grant).await;
        }
        Ok(json!({ "class": class, "ready": ready }))
    }

    async fn read_delivery(
        &self,
        effect: &EffectKey,
        media: &Id,
        open_id: &Id,
    ) -> PortalResult<Value> {
        let record = self.lookup_effect(effect).await?;
        if record.media.as_ref() != Some(media) {
            return Err(PortalError::new(Reason::NotAvailable));
        }
        let delivery = record
            .opens
            .get(open_id)
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        match delivery.result {
            Some(DeliveryResult::Sent) => Ok(json!({ "result": "sent" })),
            Some(DeliveryResult::Aborted) => Ok(json!({ "result": "aborted" })),
            None => Err(PortalError::new(Reason::NotReady)),
        }
    }

    pub(crate) async fn handle_peer_private(
        &self,
        peer: &crate::private::PeerLink,
        op: &str,
        args: Value,
        fds: Vec<OwnedFd>,
    ) -> PortalResult<(Value, Vec<OwnedFd>)> {
        if matches!(
            op,
            "read_portal_shares"
                | "subscribe_portal_shares"
                | "bind_portal_indicator"
                | "stop_portal_share"
        ) {
            if !fds.is_empty() {
                return Err(PortalError::new(Reason::InvalidArgument));
            }
            let value = self.handle_shell_private(peer, op, args).await?;
            return Ok((value, Vec::new()));
        }
        if !fds.is_empty() {
            return Err(PortalError::new(Reason::InvalidArgument));
        }
        match op {
            "open_portal_remote" => {
                let args: OpenRemoteArgs = parse_args(args)?;
                let record = self.lookup_effect(&args.effect).await?;
                self.verify_frontend_peer(peer, &record).await?;
                self.open_remote(&args.effect, args.open_id).await
            }
            "report_portal_delivery" => {
                let args: ReportDeliveryArgs = parse_args(args)?;
                let record = self.lookup_effect(&args.effect).await?;
                self.verify_frontend_peer(peer, &record).await?;
                self.report_delivery(&args.effect, args.media, args.open_id, args.result)
                    .await?;
                Ok((json!({}), Vec::new()))
            }
            "read_portal_video_class" => {
                let args: ReadVideoClassArgs = parse_args(args)?;
                let record = self.lookup_effect(&args.effect).await?;
                self.verify_media_peer(peer, &record).await?;
                Ok((
                    self.read_video_class(&args.effect, &args.media).await?,
                    Vec::new(),
                ))
            }
            "read_portal_delivery" => {
                let args: ReadDeliveryArgs = parse_args(args)?;
                let record = self.lookup_effect(&args.effect).await?;
                self.verify_media_peer(peer, &record).await?;
                Ok((
                    self.read_delivery(&args.effect, &args.media, &args.open_id)
                        .await?,
                    Vec::new(),
                ))
            }
            _ => Err(PortalError::new(Reason::Unsupported)),
        }
    }

    pub(crate) async fn handle_recording_backend_private(
        &self,
        peer: &crate::private::PeerLink,
        op: &str,
        args: Value,
    ) -> PortalResult<(Value, Vec<OwnedFd>)> {
        if op != "read_capture_effect" {
            return Err(PortalError::new(Reason::Unsupported));
        }
        let capture_value = args
            .get("capture")
            .cloned()
            .ok_or_else(|| PortalError::with_detail(Reason::InvalidArgument, "missing capture"))?;
        let capture: crate::protocol::CaptureRef = serde_json::from_value(capture_value)
            .map_err(|_| PortalError::new(Reason::InvalidArgument))?;
        capture.validate()?;
        let _role = self
            .world
            .authority
            .check_input_role(&capture.context, "recorder", peer.pidfd_dup()?)
            .await?;
        let matching = {
            let state = self.state.lock().await;
            state
                .effects
                .values()
                .find(|record| capture_ref_matches(record, &capture))
                .cloned()
        };
        let Some(record) = matching else {
            return Err(PortalError::new(Reason::NotAvailable));
        };
        if record.revoked || record.lifecycle == Lifecycle::Closing {
            let _ = self.seal_effect(&record.effect.grant).await;
            self.refresh_effect(&record.effect.grant).await;
        }
        let record = self.lookup_effect(&record.effect).await?;
        if record.lifecycle == Lifecycle::Closed && record.proofs_complete() {
            return Ok((json!({ "capture": capture, "state": "closed" }), Vec::new()));
        }
        if record.revoked || record.lifecycle == Lifecycle::Closing {
            return Ok((
                json!({ "capture": capture, "state": "closing" }),
                Vec::new(),
            ));
        }
        let Some(media) = &record.media else {
            return Err(PortalError::new(Reason::NotReady));
        };
        let Some(open_id) = &record.sent_open else {
            return Err(PortalError::new(Reason::NotReady));
        };
        let delivery = record
            .opens
            .get(open_id)
            .ok_or_else(|| PortalError::new(Reason::NotReady))?;
        if delivery.result != Some(DeliveryResult::Sent)
            || delivery.remote_cookie.is_none()
            || delivery.expires_at_ns.unwrap_or(0) <= self.world.now_ns()
        {
            return Err(PortalError::new(Reason::NotReady));
        }
        let remote = self
            .world
            .media
            .read_portal_remote(&record.request_route, &record.effect, media, open_id)
            .await?;
        let approved: HashSet<u32> = record.streams.iter().map(|stream| stream.node).collect();
        let remote_set: HashSet<u32> = remote.stream_ids.iter().copied().collect();
        if remote.open_id != *open_id
            || remote_set != approved
            || remote.remote_cookie != delivery.remote_cookie.expect("checked")
            || remote.expires_at_ns.get() <= self.world.now_ns()
        {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        Ok((
            json!({
                "capture": capture,
                "state": "open",
                "stream_ids": remote.stream_ids,
                "remote_cookie": remote.remote_cookie,
                "expires_at_ns": remote.expires_at_ns,
            }),
            Vec::new(),
        ))
    }
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: Value) -> PortalResult<T> {
    serde_json::from_value(args).map_err(|_| PortalError::new(Reason::InvalidArgument))
}

fn capture_ref_matches(record: &EffectRecord, capture: &crate::protocol::CaptureRef) -> bool {
    record.class == EffectClass::LocalRecording
        && record.capture_route.context == capture.context
        && record.capture_route.portal_generation == capture.portal_generation
        && record.capture_route.frontend == capture.frontend
        && record.effect.request.sender == capture.sender
        && record.effect.request.request == capture.start_request
        && record.effect.request.session.as_deref() == Some(capture.session.as_str())
}
