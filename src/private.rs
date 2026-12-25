//! Private `org.luwe.portal.effects` 1.0 client/server framing (C-222).

use std::collections::VecDeque;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::protocol::{
    negotiate, Envelope, Id, NegotiatedSchema, PortalError, PortalResult, Reason,
    PORTAL_EFFECTS_MAJOR, PORTAL_EFFECTS_MINOR, PORTAL_EFFECTS_SCHEMA,
};
use crate::transport::{pidfd_for, SeqPacket, SeqPacketListener};

pub struct PeerClient {
    conn: SeqPacket,
    pending: Mutex<VecDeque<(Vec<u8>, Vec<OwnedFd>)>>,
}

impl PeerClient {
    pub fn connect(path: &str) -> PortalResult<Self> {
        let client = Self::connect_raw(path)?;
        client.negotiate()?;
        Ok(client)
    }

    pub fn connect_raw(path: &str) -> PortalResult<Self> {
        let conn =
            SeqPacket::connect(path).map_err(|_| PortalError::new(Reason::AuthorityUnavailable))?;
        Ok(PeerClient {
            conn,
            pending: Mutex::new(VecDeque::new()),
        })
    }

    pub fn from_socket(conn: SeqPacket) -> PortalResult<Self> {
        let client = PeerClient {
            conn,
            pending: Mutex::new(VecDeque::new()),
        };
        client.negotiate()?;
        Ok(client)
    }

    pub fn raw_conn(&self) -> &SeqPacket {
        &self.conn
    }

    pub fn negotiate(&self) -> PortalResult<NegotiatedSchema> {
        let id = Id::new_random();
        let args = json!({
            "schema": PORTAL_EFFECTS_SCHEMA,
            "major": PORTAL_EFFECTS_MAJOR,
            "minor": PORTAL_EFFECTS_MINOR,
        });
        let envelope = Envelope::Call {
            id: id.clone(),
            op: "negotiate".into(),
            args,
        };
        let text = envelope.to_json()?;
        self.conn.send(text.as_bytes(), &[])?;
        let (payload, _fds) = self.recv_raw()?;
        let reply = Envelope::parse(
            std::str::from_utf8(&payload).map_err(|_| PortalError::new(Reason::InvalidArgument))?,
        )?;
        match reply {
            Envelope::Reply {
                id: reply_id,
                result,
                error,
            } if reply_id == id => {
                if let Some(reason) = error {
                    return Err(PortalError::new(reason));
                }
                let result = result.ok_or_else(|| {
                    PortalError::with_detail(Reason::InvalidArgument, "missing negotiate result")
                })?;
                let negotiated: NegotiatedSchema =
                    serde_json::from_value(result).map_err(|_| {
                        PortalError::with_detail(
                            Reason::InvalidArgument,
                            "negotiate result must echo schema, major, minor",
                        )
                    })?;
                if negotiated.schema != PORTAL_EFFECTS_SCHEMA
                    || negotiated.major != PORTAL_EFFECTS_MAJOR
                    || negotiated.minor != PORTAL_EFFECTS_MINOR
                {
                    return Err(PortalError::new(Reason::ProtocolMismatch));
                }
                Ok(negotiated)
            }
            _ => Err(PortalError::new(Reason::ProtocolMismatch)),
        }
    }

    pub fn call(
        &self,
        op: &str,
        args: Value,
        fds: &[RawFd],
    ) -> PortalResult<(Value, Vec<OwnedFd>)> {
        let id = Id::new_random();
        let envelope = Envelope::Call {
            id: id.clone(),
            op: op.to_string(),
            args,
        };
        let text = envelope.to_json()?;
        self.conn.send(text.as_bytes(), fds)?;
        loop {
            let (payload, received_fds) = self.recv_raw()?;
            let text = std::str::from_utf8(&payload)
                .map_err(|_| PortalError::new(Reason::InvalidArgument))?;
            match Envelope::parse(text)? {
                Envelope::Reply {
                    id: reply_id,
                    result,
                    error,
                } if reply_id == id => {
                    if let Some(reason) = error {
                        return Err(PortalError::new(reason));
                    }
                    return Ok((result.unwrap_or(Value::Null), received_fds));
                }
                Envelope::Event { .. } | Envelope::Resync { .. } => {
                    if let Ok(mut pending) = self.pending.lock() {
                        pending.push_back((payload, received_fds));
                    }
                }
                Envelope::Heartbeat => continue,
                _ => return Err(PortalError::new(Reason::ProtocolMismatch)),
            }
        }
    }

    pub fn send_event(&self, topic: &str, sequence: u64, record: Value) -> PortalResult<()> {
        let envelope = Envelope::Event {
            topic: topic.to_string(),
            sequence: crate::protocol::Counter::new(sequence).non_zero()?,
            record,
        };
        let text = envelope.to_json()?;
        self.conn.send(text.as_bytes(), &[])
    }

    pub fn send_resync(&self, topic: &str) -> PortalResult<()> {
        let envelope = Envelope::Resync {
            topic: topic.to_string(),
            error: Reason::ResyncRequired,
        };
        let text = envelope.to_json()?;
        self.conn.send(text.as_bytes(), &[])
    }

    pub fn recv_packet(&self) -> PortalResult<(Vec<u8>, Vec<OwnedFd>)> {
        if let Ok(mut pending) = self.pending.lock() {
            if let Some(packet) = pending.pop_front() {
                return Ok(packet);
            }
        }
        self.recv_raw()
    }

    fn recv_raw(&self) -> PortalResult<(Vec<u8>, Vec<OwnedFd>)> {
        let packet = self.conn.recv()?;
        Ok((packet.payload, packet.fds))
    }

    pub fn send_heartbeat(&self) -> PortalResult<()> {
        let text = Envelope::Heartbeat.to_json()?;
        self.conn.send(text.as_bytes(), &[])
    }
}

pub struct PeerLink {
    pub pid: u32,
    pub uid: u32,
    pub connection_id: Id,
    pidfd: Arc<OwnedFd>,
    events: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
}

impl PeerLink {
    pub fn new(pid: u32, uid: u32) -> PortalResult<Self> {
        let pidfd = pidfd_for(pid).map_err(|_| PortalError::new(Reason::Unauthenticated))?;
        Ok(Self {
            pid,
            uid,
            connection_id: Id::new_random(),
            pidfd: Arc::new(pidfd),
            events: None,
        })
    }

    pub fn test_link(
        pid: u32,
        uid: u32,
        connection_id: Id,
    ) -> (Self, tokio::sync::mpsc::UnboundedReceiver<Value>) {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let pidfd = pidfd_for(pid).expect("pidfd_open for test peer");
        (
            Self {
                pid,
                uid,
                connection_id,
                pidfd: Arc::new(pidfd),
                events: Some(sender),
            },
            receiver,
        )
    }

    pub fn attach_events(&mut self, sender: tokio::sync::mpsc::UnboundedSender<Value>) {
        self.events = Some(sender);
    }

    pub fn event_sender(&self) -> PortalResult<tokio::sync::mpsc::UnboundedSender<Value>> {
        self.events
            .clone()
            .ok_or_else(|| PortalError::new(Reason::NotReady))
    }

    pub fn pidfd_dup(&self) -> PortalResult<OwnedFd> {
        self.pidfd
            .try_clone()
            .map_err(|_| PortalError::new(Reason::Unauthenticated))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateEndpointKind {
    Peer,
    RecordingBackend,
}

#[async_trait]
pub trait PrivateHandler: Send + Sync {
    async fn handle_private(
        &self,
        endpoint: PrivateEndpointKind,
        peer: &PeerLink,
        op: &str,
        args: Value,
        fds: Vec<OwnedFd>,
    ) -> PortalResult<(Value, Vec<OwnedFd>)>;
}

/// Serves one private listener on a dedicated blocking thread per connection.
/// The listener thread only owns framing and forwards calls to the async
/// backend on the runtime handle.
pub fn spawn_private_listener(
    listener: SeqPacketListener,
    endpoint: PrivateEndpointKind,
    handler: Arc<dyn PrivateHandler>,
    runtime: tokio::runtime::Handle,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || loop {
        let accepted = match listener.accept() {
            Ok(accepted) => accepted,
            Err(_) => break,
        };
        let handler = handler.clone();
        let runtime = runtime.clone();
        std::thread::spawn(move || {
            serve_private_connection(accepted, endpoint, handler, runtime);
        });
    })
}

pub fn serve_private_connection(
    conn: SeqPacket,
    endpoint: PrivateEndpointKind,
    handler: Arc<dyn PrivateHandler>,
    runtime: tokio::runtime::Handle,
) {
    let Ok(initial) = conn.initial_peer() else {
        return;
    };
    let Ok(mut peer) = PeerLink::new(initial.pid, initial.uid) else {
        return;
    };
    if let Ok(writer) = conn.try_clone() {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<Value>();
        peer.attach_events(sender);
        std::thread::spawn(move || {
            while let Some(value) = receiver.blocking_recv() {
                let text = value.to_string();
                if writer.send(text.as_bytes(), &[]).is_err() {
                    return;
                }
            }
        });
    }
    let mut negotiated = false;
    loop {
        let Ok(packet) = conn.recv() else {
            return;
        };
        let Ok(text) = std::str::from_utf8(&packet.payload) else {
            return;
        };
        let Ok(envelope) = Envelope::parse(text) else {
            return;
        };
        match envelope {
            Envelope::Call { id, op, args } => {
                if !negotiated {
                    if op != "negotiate" {
                        let _ = send_reply_error(&conn, &id, Reason::ProtocolMismatch);
                        return;
                    }
                    let result = match negotiate(&args) {
                        Ok(negotiated_schema) => json!({
                            "schema": negotiated_schema.schema,
                            "major": negotiated_schema.major,
                            "minor": negotiated_schema.minor,
                        }),
                        Err(error) => {
                            let _ = send_reply_error(&conn, &id, error.reason);
                            return;
                        }
                    };
                    let _ = send_reply_result(&conn, &id, result, &[]);
                    negotiated = true;
                    continue;
                }
                let response = runtime
                    .block_on(handler.handle_private(endpoint, &peer, &op, args, packet.fds));
                match response {
                    Ok((result, out_fds)) => {
                        let raw: Vec<RawFd> = out_fds.iter().map(AsRawFd::as_raw_fd).collect();
                        if send_reply_result(&conn, &id, result, &raw).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        if send_reply_error(&conn, &id, error.reason).is_err() {
                            return;
                        }
                    }
                }
            }
            Envelope::Heartbeat => {
                let _ = conn.send(
                    Envelope::Heartbeat.to_json().unwrap_or_default().as_bytes(),
                    &[],
                );
            }
            _ => return,
        }
    }
}

fn send_reply_result(conn: &SeqPacket, id: &Id, result: Value, fds: &[RawFd]) -> PortalResult<()> {
    let envelope = Envelope::Reply {
        id: id.clone(),
        result: Some(result),
        error: None,
    };
    conn.send(envelope.to_json()?.as_bytes(), fds)
}

fn send_reply_error(conn: &SeqPacket, id: &Id, reason: Reason) -> PortalResult<()> {
    let envelope = Envelope::Reply {
        id: id.clone(),
        result: None,
        error: Some(reason),
    };
    conn.send(envelope.to_json()?.as_bytes(), &[])
}

/// Sends a call on a connected socket pair in tests or embedded use.
pub fn send_call(conn: &SeqPacket, op: &str, args: Value, fds: &[RawFd]) -> PortalResult<Id> {
    let id = Id::new_random();
    let envelope = Envelope::Call {
        id: id.clone(),
        op: op.to_string(),
        args,
    };
    conn.send(envelope.to_json()?.as_bytes(), fds)?;
    Ok(id)
}

pub fn send_fd_list(conn: &SeqPacket, fds: &[OwnedFd]) -> PortalResult<()> {
    let raw: Vec<RawFd> = fds.iter().map(AsRawFd::as_raw_fd).collect();
    conn.send(b"{}", &raw)
}
