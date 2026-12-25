//! C-38 portal share projection, per-row stop and close-evidence merges.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::protocol::{Context, Counter, Id, PortalError, PortalResult, Reason, Ref};

pub const SHARE_RETENTION_NS: u64 = 600 * 1_000_000_000;
pub const PORTAL_SHARES_TOPIC: &str = "portal_shares";
pub const PORTAL_PANEL_TOPIC: &str = "portal_panel";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareState {
    Viewing,
    Controlling,
    Closing,
    Closed,
}

impl ShareState {
    pub fn as_str(self) -> &'static str {
        match self {
            ShareState::Viewing => "viewing",
            ShareState::Controlling => "controlling",
            ShareState::Closing => "closing",
            ShareState::Closed => "closed",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, ShareState::Closed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareRow {
    pub share: Id,
    pub grant: Id,
    pub revision: Counter,
    pub app_label: String,
    pub state: ShareState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareRecord {
    pub context: Context,
    pub share: Id,
    pub grant: Id,
    pub app_label: String,
    pub revision: u64,
    pub state: ShareState,
    pub view_only: bool,
    pub input_required: bool,
    pub exposed: bool,
    pub closed_at_ns: Option<u64>,
}

impl ShareRecord {
    pub fn row(&self) -> ShareRow {
        ShareRow {
            share: self.share.clone(),
            grant: self.grant.clone(),
            revision: Counter::new(self.revision),
            app_label: self.app_label.clone(),
            state: self.state,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ShareSubscriber {
    pub connection_id: Id,
    pub context: Context,
    pub shell_role_instance: Id,
    pub shell_generation: Id,
    pub last_sequence: u64,
    pub active: bool,
    pub sender: tokio::sync::mpsc::UnboundedSender<Value>,
}

#[derive(Debug, Clone)]
pub struct ShareSnapshotCursor {
    pub connection_id: Id,
    pub context: Context,
    pub sequence: u64,
}

#[derive(Debug, Default)]
pub struct ShareProjection {
    pub rows: HashMap<Id, ShareRecord>,
    pub grants: HashMap<Id, Id>,
    pub sequences: HashMap<Context, u64>,
    pub snapshots: HashMap<Id, ShareSnapshotCursor>,
    pub subscribers: HashMap<Id, ShareSubscriber>,
    pub locked_contexts: HashSet<Context>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareSnapshot {
    pub cursor: Id,
    pub sequence: Counter,
    pub context: Context,
    pub rows: Vec<ShareRow>,
}

#[derive(Debug, Clone)]
pub struct IndicatorBinding {
    pub connection_id: Id,
    pub cursor: Id,
    pub context: Context,
    pub output: Ref,
    pub host: Ref,
    pub host_generation: Id,
    pub shell_role_instance: Id,
    pub shell_generation: Id,
    pub layout_revision: Counter,
    pub panel_cursor: Option<Id>,
    pub valid: bool,
}

impl ShareProjection {
    pub fn register_effect(
        &mut self,
        context: &Context,
        grant: &Id,
        app_label: &str,
        view_only: bool,
        input_required: bool,
    ) -> Id {
        let share = Id::new_random();
        let record = ShareRecord {
            context: context.clone(),
            share: share.clone(),
            grant: grant.clone(),
            app_label: app_label.to_string(),
            revision: 1,
            state: if view_only {
                ShareState::Viewing
            } else {
                ShareState::Controlling
            },
            view_only,
            input_required,
            exposed: false,
            closed_at_ns: None,
        };
        self.rows.insert(share.clone(), record);
        self.grants.insert(grant.clone(), share.clone());
        share
    }

    pub fn share_for_grant(&self, grant: &Id) -> Option<&ShareRecord> {
        self.grants
            .get(grant)
            .and_then(|share| self.rows.get(share))
    }

    pub fn share_for_grant_mut(&mut self, grant: &Id) -> Option<&mut ShareRecord> {
        let share = self.grants.get(grant)?.clone();
        self.rows.get_mut(&share)
    }

    pub fn current_sequence(&self, context: &Context) -> u64 {
        self.sequences.get(context).copied().unwrap_or(0)
    }

    fn advance_sequence(&mut self, context: &Context) -> u64 {
        let entry = self.sequences.entry(context.clone()).or_insert(0);
        *entry += 1;
        *entry
    }

    pub fn expose(&mut self, share: &Id, controlling: bool) -> PortalResult<u64> {
        let record = self
            .rows
            .get_mut(share)
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        let mut changed = false;
        if !record.exposed {
            record.exposed = true;
            record.revision += 1;
            changed = true;
        }
        let state = if controlling {
            ShareState::Controlling
        } else {
            ShareState::Viewing
        };
        if record.state != state {
            record.state = state;
            record.revision += 1;
            changed = true;
        }
        let context = record.context.clone();
        Ok(if changed {
            self.advance_sequence(&context)
        } else {
            self.current_sequence(&context)
        })
    }

    pub fn seal(&mut self, share: &Id) -> PortalResult<u64> {
        let record = self
            .rows
            .get_mut(share)
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        let mut changed = false;
        if record.state != ShareState::Closing && record.state != ShareState::Closed {
            record.state = ShareState::Closing;
            record.revision += 1;
            changed = true;
        }
        let context = record.context.clone();
        Ok(if changed {
            self.advance_sequence(&context)
        } else {
            self.current_sequence(&context)
        })
    }

    pub fn close(&mut self, share: &Id, now_ns: u64) -> PortalResult<u64> {
        let record = self
            .rows
            .get_mut(share)
            .ok_or_else(|| PortalError::new(Reason::NotAvailable))?;
        let mut changed = false;
        if record.state != ShareState::Closed {
            record.state = ShareState::Closed;
            record.revision += 1;
            record.closed_at_ns = Some(now_ns);
            changed = true;
        }
        let context = record.context.clone();
        Ok(if changed {
            self.advance_sequence(&context)
        } else {
            self.current_sequence(&context)
        })
    }

    pub fn prune_closed(&mut self, now_ns: u64) {
        let mut remove = Vec::new();
        for (share, record) in &self.rows {
            if record.state == ShareState::Closed {
                if let Some(closed_at) = record.closed_at_ns {
                    if now_ns >= closed_at.saturating_add(SHARE_RETENTION_NS) {
                        remove.push(share.clone());
                    }
                }
            }
        }
        for share in remove {
            if let Some(record) = self.rows.remove(&share) {
                self.grants.remove(&record.grant);
            }
        }
    }

    pub fn visible_rows(&self, context: &Context, now_ns: u64) -> PortalResult<Vec<ShareRow>> {
        if self.locked_contexts.contains(context) {
            return Err(PortalError::with_detail(
                Reason::NotAuthorized,
                "locked context does not project source details",
            ));
        }
        let mut rows: Vec<ShareRow> = self
            .rows
            .values()
            .filter(|record| &record.context == context)
            .filter(|record| record.exposed)
            .filter(|record| match record.state {
                ShareState::Closed => record
                    .closed_at_ns
                    .is_some_and(|closed| now_ns < closed.saturating_add(SHARE_RETENTION_NS)),
                _ => true,
            })
            .map(ShareRecord::row)
            .collect();
        rows.sort_by(|left, right| left.share.as_str().cmp(right.share.as_str()));
        Ok(rows)
    }

    pub fn read(
        &mut self,
        context: &Context,
        connection_id: &Id,
        now_ns: u64,
    ) -> PortalResult<ShareSnapshot> {
        self.prune_closed(now_ns);
        let rows = self.visible_rows(context, now_ns)?;
        let sequence = self.current_sequence(context);
        let cursor = Id::new_random();
        self.snapshots.insert(
            cursor.clone(),
            ShareSnapshotCursor {
                connection_id: connection_id.clone(),
                context: context.clone(),
                sequence,
            },
        );
        Ok(ShareSnapshot {
            cursor,
            sequence: Counter::new(sequence),
            context: context.clone(),
            rows,
        })
    }

    pub fn subscribe(
        &mut self,
        cursor: &Id,
        connection_id: &Id,
        shell_role_instance: &Id,
        shell_generation: &Id,
        sender: tokio::sync::mpsc::UnboundedSender<Value>,
    ) -> PortalResult<ShareSnapshotCursor> {
        let snapshot = self.snapshots.get(cursor).cloned().ok_or_else(|| {
            PortalError::with_detail(Reason::NotAvailable, "unknown share cursor")
        })?;
        if &snapshot.connection_id != connection_id {
            return Err(PortalError::with_detail(
                Reason::NotAuthorized,
                "share cursor belongs to another connection",
            ));
        }
        if snapshot.sequence != self.current_sequence(&snapshot.context) {
            return Err(PortalError::new(Reason::ResyncRequired));
        }
        self.subscribers.insert(
            cursor.clone(),
            ShareSubscriber {
                connection_id: connection_id.clone(),
                context: snapshot.context.clone(),
                shell_role_instance: shell_role_instance.clone(),
                shell_generation: shell_generation.clone(),
                last_sequence: snapshot.sequence,
                active: true,
                sender,
            },
        );
        Ok(snapshot)
    }

    pub fn has_active_subscription(
        &self,
        cursor: &Id,
        connection_id: &Id,
    ) -> Option<&ShareSubscriber> {
        self.subscribers
            .get(cursor)
            .filter(|subscriber| subscriber.active && &subscriber.connection_id == connection_id)
    }

    pub fn snapshot_cursor_for(
        &self,
        cursor: &Id,
        connection_id: &Id,
    ) -> Option<&ShareSnapshotCursor> {
        self.snapshots
            .get(cursor)
            .filter(|cursor| cursor.connection_id == *connection_id)
    }

    /// Publishes one continuous event per active subscription. A gap or
    /// serializer/queue failure deactivates that subscription and sends
    /// `resync_required`.
    pub fn publish(&mut self, context: &Context, now_ns: u64) -> Vec<Id> {
        let sequence = self.current_sequence(context);
        let rows = match self.visible_rows(context, now_ns) {
            Ok(rows) => rows,
            Err(_) => return Vec::new(),
        };
        let record = json!({
            "context": context,
            "rows": rows,
        });
        let mut broken = Vec::new();
        for (cursor, subscriber) in &mut self.subscribers {
            if !subscriber.active || &subscriber.context != context {
                continue;
            }
            if sequence == subscriber.last_sequence {
                continue;
            }
            if sequence != subscriber.last_sequence.saturating_add(1) {
                let _ = subscriber.sender.send(json!({
                    "type": "resync",
                    "topic": PORTAL_SHARES_TOPIC,
                    "error": "resync_required",
                }));
                subscriber.active = false;
                broken.push(cursor.clone());
                continue;
            }
            let event = json!({
                "type": "event",
                "topic": PORTAL_SHARES_TOPIC,
                "sequence": Counter::new(sequence),
                "record": record,
            });
            if subscriber.sender.send(event).is_err() {
                subscriber.active = false;
                broken.push(cursor.clone());
            } else {
                subscriber.last_sequence = sequence;
            }
        }
        broken
    }

    pub fn connection_lost(&mut self, connection_id: &Id) -> Vec<Context> {
        let mut contexts = HashSet::new();
        for cursor in self
            .snapshots
            .iter()
            .filter(|(_, cursor)| &cursor.connection_id == connection_id)
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>()
        {
            self.snapshots.remove(&cursor);
        }
        for subscriber in self.subscribers.values_mut() {
            if &subscriber.connection_id == connection_id {
                subscriber.active = false;
            }
        }
        self.subscribers
            .retain(|_, subscriber| &subscriber.connection_id != connection_id);
        for record in self.rows.values() {
            if record.exposed
                && record.state != ShareState::Closed
                && self
                    .subscribers
                    .values()
                    .any(|sub| sub.context == record.context && sub.active)
            {
                contexts.insert(record.context.clone());
            }
        }
        contexts.into_iter().collect()
    }

    pub fn lock(&mut self, context: &Context) {
        self.locked_contexts.insert(context.clone());
    }

    pub fn unlock(&mut self, context: &Context) {
        self.locked_contexts.remove(context);
    }

    pub fn apply_lock_indicator(
        &mut self,
        bindings: &mut HashMap<Id, IndicatorBinding>,
        context: &Context,
    ) {
        self.lock(context);
        for binding in bindings.values_mut() {
            if &binding.context == context {
                binding.valid = false;
            }
        }
    }
}

use crate::backend::PortalBackend;
use crate::world::{CheckedPeer, ReadPanelRequest};

#[derive(Debug, Deserialize)]
struct ReadSharesArgs {
    context: Context,
}

#[derive(Debug, Deserialize)]
struct SubscribeSharesArgs {
    cursor: Id,
}

#[derive(Debug, Deserialize)]
struct BindIndicatorArgs {
    context: Context,
    cursor: Id,
    output: Ref,
    host: Ref,
}

#[derive(Debug, Deserialize)]
struct StopShareArgs {
    context: Context,
    share: Id,
    grant: Id,
}

impl PortalBackend {
    async fn check_shell_peer(
        &self,
        peer: &crate::private::PeerLink,
        context: &Context,
    ) -> PortalResult<CheckedPeer> {
        let checked = self
            .world
            .authority
            .check_portal_peer(context, "shell", None, None, peer.pidfd_dup()?)
            .await?;
        if checked.context != *context || checked.role != "shell" {
            return Err(PortalError::new(Reason::NotAuthorized));
        }
        Ok(checked)
    }

    fn parse_shell_args<T: for<'de> Deserialize<'de>>(args: Value) -> PortalResult<T> {
        serde_json::from_value(args).map_err(|_| PortalError::new(Reason::InvalidArgument))
    }

    pub(crate) async fn handle_shell_private(
        &self,
        peer: &crate::private::PeerLink,
        op: &str,
        args: Value,
    ) -> PortalResult<Value> {
        match op {
            "read_portal_shares" => {
                let args: ReadSharesArgs = Self::parse_shell_args(args)?;
                args.context.validate()?;
                let _checked = self.check_shell_peer(peer, &args.context).await?;
                self.refresh_context_effects(&args.context).await;
                let now_ns = self.world.now_ns();
                let snapshot = {
                    let mut state = self.state.lock().await;
                    state
                        .shares
                        .read(&args.context, &peer.connection_id, now_ns)?
                };
                Ok(json!({
                    "cursor": snapshot.cursor,
                    "sequence": snapshot.sequence,
                    "record": {
                        "context": snapshot.context,
                        "rows": snapshot.rows,
                    },
                }))
            }
            "subscribe_portal_shares" => {
                let args: SubscribeSharesArgs = Self::parse_shell_args(args)?;
                let snapshot = {
                    let state = self.state.lock().await;
                    state
                        .shares
                        .snapshots
                        .get(&args.cursor)
                        .cloned()
                        .ok_or_else(|| PortalError::new(Reason::NotAvailable))?
                };
                snapshot.context.validate()?;
                let checked = self.check_shell_peer(peer, &snapshot.context).await?;
                let sender = peer.event_sender()?;
                let result = {
                    let mut state = self.state.lock().await;
                    state.shares.subscribe(
                        &args.cursor,
                        &peer.connection_id,
                        &checked.role_instance,
                        &checked.endpoint_generation,
                        sender,
                    )
                };
                match result {
                    Ok(_) => Ok(json!({})),
                    Err(error) if error.reason == Reason::ResyncRequired => {
                        self.invalidate_context_indicators(
                            &snapshot.context,
                            Some(&peer.connection_id),
                        )
                        .await;
                        Err(error)
                    }
                    Err(error) => Err(error),
                }
            }
            "bind_portal_indicator" => {
                let args: BindIndicatorArgs = Self::parse_shell_args(args)?;
                args.context.validate()?;
                args.output.validate_kind(&["output"])?;
                args.host.validate_kind(&["panel_host"])?;
                let checked = self.check_shell_peer(peer, &args.context).await?;
                {
                    let state = self.state.lock().await;
                    let subscriber = state
                        .shares
                        .has_active_subscription(&args.cursor, &peer.connection_id)
                        .ok_or_else(|| {
                            PortalError::with_detail(
                                Reason::NotAuthorized,
                                "indicator binding requires an active subscription",
                            )
                        })?;
                    if subscriber.context != args.context {
                        return Err(PortalError::new(Reason::NotAuthorized));
                    }
                    if subscriber.shell_role_instance != checked.role_instance
                        || subscriber.shell_generation != checked.endpoint_generation
                    {
                        return Err(PortalError::new(Reason::StaleGeneration));
                    }
                }
                let panel = self
                    .world
                    .host
                    .read_portal_panel(
                        &args.context,
                        &ReadPanelRequest {
                            context: args.context.clone(),
                            output: args.output.clone(),
                            host: args.host.clone(),
                            shell_role_instance: checked.role_instance.clone(),
                        },
                    )
                    .await?;
                if panel.record.context != args.context
                    || panel.record.output != args.output
                    || panel.record.host != args.host
                    || panel.record.shell_role_instance != checked.role_instance
                {
                    return Err(PortalError::new(Reason::NotAuthorized));
                }
                if panel.record.state != crate::world::PanelState::Mapped {
                    return Err(PortalError::new(Reason::NotReady));
                }
                let subscribed = self
                    .world
                    .host
                    .subscribe_portal_panel(&args.context, &panel.cursor)
                    .await?;
                if subscribed.record.state != crate::world::PanelState::Mapped
                    || subscribed.record.context != args.context
                    || subscribed.record.output != args.output
                    || subscribed.record.host != args.host
                {
                    return Err(PortalError::new(Reason::NotReady));
                }
                let binding_id = Id::new_random();
                let binding = IndicatorBinding {
                    connection_id: peer.connection_id.clone(),
                    cursor: args.cursor.clone(),
                    context: args.context.clone(),
                    output: args.output.clone(),
                    host: args.host.clone(),
                    host_generation: subscribed.record.host_generation.clone(),
                    shell_role_instance: checked.role_instance.clone(),
                    shell_generation: checked.endpoint_generation.clone(),
                    layout_revision: subscribed.record.layout_revision,
                    panel_cursor: Some(subscribed.cursor.clone()),
                    valid: true,
                };
                self.state
                    .lock()
                    .await
                    .indicators
                    .insert(binding_id, binding);
                Ok(json!({}))
            }
            "stop_portal_share" => {
                let args: StopShareArgs = Self::parse_shell_args(args)?;
                args.context.validate()?;
                let _checked = self.check_shell_peer(peer, &args.context).await?;
                let row = {
                    let state = self.state.lock().await;
                    state
                        .shares
                        .rows
                        .get(&args.share)
                        .cloned()
                        .ok_or_else(|| PortalError::new(Reason::NotAvailable))?
                };
                if row.context != args.context {
                    return Err(PortalError::new(Reason::NotAvailable));
                }
                if row.grant != args.grant {
                    return Err(PortalError::new(Reason::NotAuthorized));
                }
                if !row.exposed {
                    return Err(PortalError::new(Reason::NotAvailable));
                }
                if row.state != ShareState::Closed {
                    if !row.state.eq(&ShareState::Closing) {
                        let _ = self.seal_effect(&args.grant).await;
                    }
                    self.refresh_effect(&args.grant).await;
                }
                let updated = {
                    let state = self.state.lock().await;
                    state
                        .shares
                        .rows
                        .get(&args.share)
                        .cloned()
                        .ok_or_else(|| PortalError::new(Reason::NotAvailable))?
                };
                Ok(serde_json::to_value(updated.row()).unwrap_or(Value::Null))
            }
            _ => Err(PortalError::new(Reason::Unsupported)),
        }
    }

    pub(crate) async fn invalidate_context_indicators(
        &self,
        context: &Context,
        connection: Option<&Id>,
    ) {
        let mut removed = false;
        {
            let mut state = self.state.lock().await;
            let keys: Vec<Id> = state
                .indicators
                .iter()
                .filter(|(_, binding)| {
                    &binding.context == context
                        && connection
                            .map(|connection| &binding.connection_id == connection)
                            .unwrap_or(false)
                })
                .map(|(key, _)| key.clone())
                .collect();
            for key in keys {
                state.indicators.remove(&key);
                removed = true;
            }
        }
        if removed {
            let remaining = {
                let state = self.state.lock().await;
                state
                    .indicators
                    .values()
                    .any(|binding| &binding.context == context && binding.valid)
            };
            if !remaining {
                let grants: Vec<Id> = {
                    let state = self.state.lock().await;
                    state
                        .effects
                        .values()
                        .filter(|effect| {
                            &effect.context == context
                                && effect.class == crate::backend::EffectClass::AppShare
                                && !effect.revoked
                        })
                        .map(|effect| effect.effect.grant.clone())
                        .collect()
                };
                for grant in grants {
                    let _ = self.seal_effect(&grant).await;
                    self.refresh_effect(&grant).await;
                }
            }
        }
    }

    pub async fn on_indicator_lost(&self, binding_id: &Id) {
        let context = {
            let mut state = self.state.lock().await;
            state
                .indicators
                .remove(binding_id)
                .map(|binding| binding.context)
        };
        if let Some(context) = context {
            let remaining = {
                let state = self.state.lock().await;
                state
                    .indicators
                    .values()
                    .any(|binding| binding.context == context && binding.valid)
            };
            if !remaining {
                let grants: Vec<Id> = {
                    let state = self.state.lock().await;
                    state
                        .effects
                        .values()
                        .filter(|effect| {
                            effect.context == context
                                && effect.class == crate::backend::EffectClass::AppShare
                                && !effect.revoked
                        })
                        .map(|effect| effect.effect.grant.clone())
                        .collect()
                };
                for grant in grants {
                    let _ = self.seal_effect(&grant).await;
                    self.refresh_effect(&grant).await;
                }
            }
        }
    }

    pub async fn unlock_context(&self, context: &Context) {
        self.state.lock().await.shares.unlock(context);
    }
}

#[cfg(test)]
pub(crate) fn test_context() -> Context {
    use crate::protocol::Ref;
    Context {
        login: Ref {
            kind: "login".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
        domain: Ref {
            kind: "domain".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
        seat: Ref {
            kind: "seat".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
        attachment_generation: Id::new_random(),
    }
}
