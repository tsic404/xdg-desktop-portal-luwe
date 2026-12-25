//! Combined RemoteDesktop restricted co-control flow (C-39).

use std::sync::Arc;

use serde_json::json;

use crate::backend::{
    option_u64, validate_consumed_choices, EffectClass, Flow, InputGrant, Interface, PortalBackend,
    PromptOutcome, RequestGate, StandardCall, StandardOutcome, StandardResults,
};
use crate::protocol::{
    validate_label, Id, PortalError, PortalResult, PromptChoice, PromptKind, Reason, WindowKey,
};
use crate::world::{PrepareInputRequest, PreparedInput, ResourceState, SubmitInputRequest};

pub const INPUT_KEYBOARD: u32 = 1;
pub const INPUT_POINTER: u32 = 2;
pub const INPUT_TOUCH: u32 = 4;
pub const INPUT_DEVICE_MASK: u32 = INPUT_KEYBOARD | INPUT_POINTER | INPUT_TOUCH;

impl PortalBackend {
    pub async fn select_devices(
        &self,
        call: StandardCall,
        gate: Arc<RequestGate>,
    ) -> StandardOutcome {
        let _ = gate;
        let options = match call.options.as_object() {
            Some(options) => options.clone(),
            None => return StandardOutcome::failed(),
        };
        let types = match option_u64(&options, "types", INPUT_DEVICE_MASK as u64) {
            Ok(types) => types,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if types == 0 || types & !INPUT_DEVICE_MASK as u64 != 0 {
            return StandardOutcome::failed();
        }
        let (bound, session) = match self.bind_session_call(&call, false).await {
            Ok(result) => result,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if session.kind != Interface::RemoteDesktop || session.closed {
            return StandardOutcome::failed();
        }
        let _ = bound;
        let Some(session_handle) = call.session.clone() else {
            return StandardOutcome::failed();
        };
        let mut state = self.state.lock().await;
        let Some(stored) = state.sessions.get_mut(&session_handle) else {
            return StandardOutcome::failed();
        };
        if stored.active_effect.is_some() {
            return StandardOutcome::failed();
        }
        // SelectDevices records intent only; it does not grant any bit.
        stored.device_intent = Some(types as u32);
        StandardOutcome::ok(StandardResults::new())
    }

    pub async fn start_remote_desktop(
        &self,
        call: StandardCall,
        gate: Arc<RequestGate>,
    ) -> StandardOutcome {
        let (bound, session) = match self.bind_session_call(&call, false).await {
            Ok(result) => result,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if session.kind != Interface::RemoteDesktop {
            return StandardOutcome::failed();
        }
        // C-39: a pure input RemoteDesktop session is unsupported. Both a
        // same-session ScreenCast.SelectSources window intent and a non-zero
        // SelectDevices intent must exist before Start does anything.
        let Some(selection) = session.selection.clone() else {
            return StandardOutcome::failed();
        };
        let Some(device_intent) = session.device_intent else {
            return StandardOutcome::failed();
        };
        if selection.types != crate::screencast::SCREENCAST_SOURCE_WINDOW
            || selection.multiple
            || device_intent == 0
        {
            return StandardOutcome::failed();
        }
        let Some(capture_route) = session.routes.get(&Interface::ScreenCast).cloned() else {
            return StandardOutcome::failed();
        };
        if bound.recording.is_some() {
            // A prepared local recording cannot also carry RemoteDesktop input.
            return StandardOutcome::failed();
        }
        if !self.has_active_indicator(&bound.context).await {
            return StandardOutcome::failed();
        }
        let video = match self.confirm_video(&bound, &gate).await {
            Flow::Done(video) => video,
            other => return other.into_standard(),
        };
        if gate.is_closed() {
            return StandardOutcome::Closed;
        }
        // First the video window is confirmed; then an independent input
        // consent confirms actual device bits for that same window.
        let caps = match self
            .world
            .authority
            .read_portal_input_caps(&bound.origin, &video.window)
            .await
        {
            Ok(caps) => caps,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let available = device_intent & caps.devices & INPUT_DEVICE_MASK;
        if available == 0 {
            return StandardOutcome::failed();
        }
        let input_choices = match input_choices(&video.window, available) {
            Ok(choices) => choices,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let input_outcome = self
            .run_prompt(
                &gate,
                &bound.origin,
                PromptKind::Input,
                input_choices.clone(),
                None,
            )
            .await;
        let input_consent = match input_outcome {
            PromptOutcome::Confirmed { consent, .. } => consent,
            PromptOutcome::Cancelled => return StandardOutcome::cancelled(),
            PromptOutcome::Closed => return StandardOutcome::Closed,
            PromptOutcome::Failed(error) => return StandardOutcome::failed_from(error),
        };
        if gate.is_closed() {
            return StandardOutcome::Closed;
        }
        let confirmed_bits = match map_input_items(&input_choices, &input_consent.items) {
            Ok(bits) if bits != 0 && bits & !available == 0 => bits,
            _ => return StandardOutcome::failed(),
        };
        let consumed = match self
            .world
            .authority
            .consume_portal_consent(
                &bound.origin,
                &input_consent.consent,
                PromptKind::Input,
                &input_consent.revision,
                &input_consent.items,
            )
            .await
        {
            Ok(consumed) => consumed,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        if consumed.expires_at_ns.get() <= self.world.now_ns()
            || validate_consumed_choices(&consumed.choices, &input_choices, &input_consent.items)
                .is_err()
        {
            return StandardOutcome::failed();
        }
        let current_caps = match self
            .world
            .authority
            .read_portal_input_caps(&bound.origin, &video.window)
            .await
        {
            Ok(caps) => caps,
            Err(_) => return StandardOutcome::failed(),
        };
        if current_caps.lease_generation != caps.lease_generation
            || confirmed_bits & current_caps.devices != confirmed_bits
            || self.recheck_origin(&bound).await.is_err()
        {
            return StandardOutcome::failed();
        }
        let prepared = match self.establish_video_capture(&bound, &video).await {
            Ok(prepared) => prepared,
            Err(error) => return StandardOutcome::failed_from(error),
        };
        let prepared_input: PreparedInput = match self
            .world
            .authority
            .prepare_portal_input(&PrepareInputRequest {
                effect: prepared.effect.clone(),
                origin: bound.origin.clone(),
                media: prepared.media.clone(),
                window: video.window.clone(),
                devices: confirmed_bits,
                lease_generation: current_caps.lease_generation.clone(),
                consent: input_consent.consent.clone(),
                revision: input_consent.revision,
                items: input_consent.items.clone(),
            })
            .await
        {
            Ok(prepared_input) => prepared_input,
            Err(error) => {
                self.abort_video(
                    &bound.route,
                    &prepared.effect,
                    &prepared.capture,
                    &prepared.media,
                )
                .await;
                return StandardOutcome::failed_from(error);
            }
        };
        if prepared_input.devices != confirmed_bits
            || prepared_input.devices == 0
            || prepared_input.expires_at_ns.get() <= self.world.now_ns()
        {
            self.abort_video(
                &bound.route,
                &prepared.effect,
                &prepared.capture,
                &prepared.media,
            )
            .await;
            let _ = self
                .world
                .authority
                .stop_portal_input(&prepared.effect, &prepared_input.source)
                .await;
            return StandardOutcome::failed();
        }
        if gate.is_closed() {
            self.abort_video(
                &bound.route,
                &prepared.effect,
                &prepared.capture,
                &prepared.media,
            )
            .await;
            let _ = self
                .world
                .authority
                .stop_portal_input(&prepared.effect, &prepared_input.source)
                .await;
            return StandardOutcome::Closed;
        }
        let grant = InputGrant {
            source: prepared_input.source.clone(),
            devices: prepared_input.devices,
            lease_generation: current_caps.lease_generation,
            window: video.window.clone(),
            media: prepared.media.clone(),
            expires_at_ns: prepared_input.expires_at_ns.get(),
        };
        let streams = match self
            .activate_video(
                &bound,
                EffectClass::AppShare,
                None,
                &video,
                &prepared,
                capture_route,
                Some(grant),
                call.session.clone(),
            )
            .await
        {
            Ok(streams) => streams,
            Err(error) => {
                let _ = self
                    .world
                    .authority
                    .stop_portal_input(&prepared.effect, &prepared_input.source)
                    .await;
                return StandardOutcome::failed_from(error);
            }
        };
        StandardOutcome::ok(
            StandardResults::new()
                .u32("devices", prepared_input.devices)
                .boolean("clipboard_enabled", false)
                .streams("streams", crate::screenshot::stream_out(&streams)),
        )
    }

    pub async fn connect_to_eis(&self, call: StandardCall) -> StandardOutcome {
        if call.dispatch_serial == 0 {
            return StandardOutcome::failed();
        }
        let Some(session_handle) = call.session.as_ref() else {
            return StandardOutcome::failed();
        };
        let session = match self
            .state
            .lock()
            .await
            .sessions
            .get(session_handle)
            .cloned()
        {
            Some(session) => session,
            None => return StandardOutcome::failed(),
        };
        if session.closed || session.kind != Interface::RemoteDesktop {
            return StandardOutcome::failed();
        }
        if session.app_id != call.app_id {
            return StandardOutcome::failed();
        }
        let Some(route) = session.routes.get(&Interface::RemoteDesktop) else {
            return StandardOutcome::failed();
        };
        if route.frontend != call.sender {
            return StandardOutcome::failed();
        }
        let Some(grant) = session.active_effect.clone() else {
            return StandardOutcome::failed();
        };
        let record = {
            let mut state = self.state.lock().await;
            let Some(record) = state.effects.get_mut(&grant) else {
                return StandardOutcome::failed();
            };
            if record.revoked || record.expires_at_ns <= self.world.now_ns() {
                return StandardOutcome::failed();
            }
            if record.eis_issued {
                // At most one live EIS connection; never duplicate the fd.
                return StandardOutcome::failed();
            }
            let Some(input) = record.input.clone() else {
                return StandardOutcome::failed();
            };
            record.eis_issued = true;
            (record.effect.clone(), input)
        };
        let gate = self
            .world
            .authority
            .read_portal_input_gate(&record.0, &record.1.source)
            .await;
        let target = self
            .world
            .host
            .read_portal_input_target(route, &record.0, &record.1.source)
            .await;
        let prepared_or_active =
            |state: ResourceState| matches!(state, ResourceState::Prepared | ResourceState::Active);
        if !gate.is_ok_and(|readback| prepared_or_active(readback.state))
            || !target.is_ok_and(|readback| prepared_or_active(readback.state))
        {
            return StandardOutcome::failed();
        }
        match self
            .world
            .authority
            .open_portal_eis(&record.0, &record.1.source)
            .await
        {
            Ok(fd) => StandardOutcome::Fd(fd),
            Err(_) => StandardOutcome::failed(),
        }
    }

    pub async fn notify_input(&self, call: StandardCall, method: &str) -> StandardOutcome {
        if call.dispatch_serial == 0 {
            return StandardOutcome::failed();
        }
        let Some(required_bit) = required_input_bit(method) else {
            return StandardOutcome::failed();
        };
        let Some(session_handle) = call.session.as_ref() else {
            return StandardOutcome::failed();
        };
        let session = match self
            .state
            .lock()
            .await
            .sessions
            .get(session_handle)
            .cloned()
        {
            Some(session) => session,
            None => return StandardOutcome::failed(),
        };
        if session.closed || session.kind != Interface::RemoteDesktop {
            return StandardOutcome::failed();
        }
        let Some(route) = session.routes.get(&Interface::RemoteDesktop) else {
            return StandardOutcome::failed();
        };
        if route.frontend != call.sender {
            return StandardOutcome::failed();
        }
        let Some(grant) = session.active_effect.clone() else {
            return StandardOutcome::failed();
        };
        let record = {
            let state = self.state.lock().await;
            let Some(record) = state.effects.get(&grant) else {
                return StandardOutcome::failed();
            };
            if record.revoked || record.expires_at_ns <= self.world.now_ns() {
                return StandardOutcome::failed();
            }
            let Some(input) = &record.input else {
                return StandardOutcome::failed();
            };
            if input.devices & required_bit == 0 {
                return StandardOutcome::failed();
            }
            (record.effect.clone(), input.source.clone())
        };
        let gate = self
            .world
            .authority
            .read_portal_input_gate(&record.0, &record.1)
            .await;
        let target = self
            .world
            .host
            .read_portal_input_target(route, &record.0, &record.1)
            .await;
        if !gate.is_ok_and(|readback| readback.state == ResourceState::Active)
            || !target.is_ok_and(|readback| readback.state == ResourceState::Active)
        {
            // Prepared gates do not execute events.
            return StandardOutcome::failed();
        }
        let body = call.input_event.unwrap_or_else(|| json!({}));
        if !body.is_object()
            || body.as_object().is_some_and(|object| {
                object.contains_key("session")
                    || object.contains_key("session_handle")
                    || object.contains_key("authorization")
                    || object.contains_key("grant")
                    || object.contains_key("effect")
            })
        {
            return StandardOutcome::failed();
        }
        let event = json!({
            "method": method,
            "body": body,
        });
        match self
            .world
            .authority
            .submit_portal_input(&SubmitInputRequest {
                effect: record.0,
                source: record.1,
                event_id: Id::new_random(),
                event,
            })
            .await
        {
            Ok(()) => StandardOutcome::ok(StandardResults::new()),
            Err(error) => StandardOutcome::failed_from(error),
        }
    }
}

fn input_choices(window: &WindowKey, bits: u32) -> PortalResult<Vec<PromptChoice>> {
    let mut choices = Vec::new();
    for (bit, label) in [
        (INPUT_KEYBOARD, "键盘"),
        (INPUT_POINTER, "指针"),
        (INPUT_TOUCH, "触摸屏"),
    ] {
        if bits & bit == 0 {
            continue;
        }
        validate_label(label)?;
        choices.push(PromptChoice {
            item: Id::new_random(),
            label: label.to_string(),
            window: Some(window.clone()),
            device: Some(bit),
        });
    }
    crate::protocol::validate_choices(PromptKind::Input, &choices)?;
    Ok(choices)
}

fn map_input_items(choices: &[PromptChoice], items: &[Id]) -> PortalResult<u32> {
    if items.is_empty() {
        return Err(PortalError::new(Reason::InvalidArgument));
    }
    let mut bits = 0u32;
    for item in items {
        let choice = choices
            .iter()
            .find(|choice| &choice.item == item)
            .ok_or_else(|| PortalError::new(Reason::NotAuthorized))?;
        let bit = choice
            .device
            .ok_or_else(|| PortalError::new(Reason::InvalidArgument))?;
        if bits & bit != 0 {
            return Err(PortalError::new(Reason::InvalidArgument));
        }
        bits |= bit;
    }
    Ok(bits)
}

fn required_input_bit(method: &str) -> Option<u32> {
    match method {
        "NotifyPointerMotion"
        | "NotifyPointerMotionAbsolute"
        | "NotifyPointerButton"
        | "NotifyPointerAxis"
        | "NotifyPointerAxisDiscrete" => Some(INPUT_POINTER),
        "NotifyKeyboardKeycode" | "NotifyKeyboardKeysym" => Some(INPUT_KEYBOARD),
        "NotifyTouchDown" | "NotifyTouchMotion" | "NotifyTouchUp" => Some(INPUT_TOUCH),
        _ => None,
    }
}
