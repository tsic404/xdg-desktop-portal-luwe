use std::os::fd::AsRawFd;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::private::{
    serve_private_connection, spawn_private_listener, PeerClient, PeerLink, PrivateEndpointKind,
    PrivateHandler,
};
use crate::protocol::{Envelope, Id, PortalError, PortalResult, Reason};
use crate::test_support::memfd;
use crate::transport::{SeqPacket, SeqPacketListener};

struct EchoHandler;

#[async_trait]
impl PrivateHandler for EchoHandler {
    async fn handle_private(
        &self,
        _endpoint: PrivateEndpointKind,
        peer: &PeerLink,
        op: &str,
        args: Value,
        fds: Vec<std::os::fd::OwnedFd>,
    ) -> PortalResult<(Value, Vec<std::os::fd::OwnedFd>)> {
        match op {
            "echo" => Ok((json!({"echo": args, "peer": peer.pid}), vec![memfd(b"out")])),
            "event" => {
                if let Ok(sender) = peer.event_sender() {
                    let _ = sender.send(json!({
                        "type": "event",
                        "topic": "portal_shares",
                        "sequence": "1",
                        "record": {"rows": []},
                    }));
                }
                // Let the event writer deliver before the reply so the client
                // has to buffer interleaved events.
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                Ok((json!({"ok": true}), Vec::new()))
            }
            "fd_count" => Ok((json!({"count": fds.len()}), Vec::new())),
            "fail" => Err(PortalError::new(Reason::NotAuthorized)),
            _ => Err(PortalError::new(Reason::Unsupported)),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socket_pair_negotiates_and_roundtrips_calls_errors_and_events() {
    let (client_side, server_side) = SeqPacket::pair().unwrap();
    let runtime = tokio::runtime::Handle::current();
    let server = std::thread::spawn(move || {
        serve_private_connection(
            server_side,
            PrivateEndpointKind::Peer,
            Arc::new(EchoHandler),
            runtime,
        );
    });
    let client = PeerClient::from_socket(client_side).unwrap();
    let (result, fds) = client.call("echo", json!({"x": 1}), &[]).unwrap();
    assert_eq!(result["echo"]["x"], 1);
    assert_eq!(result["peer"], std::process::id());
    assert_eq!(fds.len(), 1);
    let fd = memfd(b"in");
    let (result, _) = client
        .call("fd_count", json!({}), &[fd.as_raw_fd()])
        .unwrap();
    assert_eq!(result["count"], 1);
    let error = client.call("fail", json!({}), &[]).unwrap_err();
    assert_eq!(error.reason, Reason::NotAuthorized);
    let error = client.call("nope", json!({}), &[]).unwrap_err();
    assert_eq!(error.reason, Reason::Unsupported);
    let (_, _) = client.call("event", json!({}), &[]).unwrap();
    let (payload, _) = client.recv_packet().unwrap();
    let envelope = Envelope::parse(std::str::from_utf8(&payload).unwrap()).unwrap();
    match envelope {
        Envelope::Event {
            topic, sequence, ..
        } => {
            assert_eq!(topic, "portal_shares");
            assert_eq!(sequence.get(), 1);
        }
        other => panic!("unexpected envelope: {other:?}"),
    }
    drop(client);
    let _ = server.join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_call_without_negotiation_is_rejected() {
    let (client_side, server_side) = SeqPacket::pair().unwrap();
    let runtime = tokio::runtime::Handle::current();
    let server = std::thread::spawn(move || {
        serve_private_connection(
            server_side,
            PrivateEndpointKind::Peer,
            Arc::new(EchoHandler),
            runtime,
        );
    });
    let id = Id::new_random();
    let call = Envelope::Call {
        id: id.clone(),
        op: "echo".into(),
        args: json!({}),
    };
    client_side
        .send(call.to_json().unwrap().as_bytes(), &[])
        .unwrap();
    let packet = client_side.recv().unwrap();
    let reply = Envelope::parse(std::str::from_utf8(&packet.payload).unwrap()).unwrap();
    match reply {
        Envelope::Reply { error, .. } => assert_eq!(error, Some(Reason::ProtocolMismatch)),
        other => panic!("unexpected envelope: {other:?}"),
    }
    drop(client_side);
    let _ = server.join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_envelope_closes_the_connection() {
    let (client_side, server_side) = SeqPacket::pair().unwrap();
    let runtime = tokio::runtime::Handle::current();
    let server = std::thread::spawn(move || {
        serve_private_connection(
            server_side,
            PrivateEndpointKind::RecordingBackend,
            Arc::new(EchoHandler),
            runtime,
        );
    });
    client_side.send(b"not-json", &[]).unwrap();
    assert_eq!(
        client_side.recv().unwrap_err().reason,
        Reason::AuthorityUnavailable
    );
    let _ = server.join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawned_listener_accepts_and_negotiates() {
    let path = std::env::temp_dir()
        .join(format!("luwe-private-test-{}.sock", std::process::id()))
        .to_string_lossy()
        .to_string();
    let _ = std::fs::remove_file(&path);
    let listener = SeqPacketListener::bind_listener(&path).unwrap();
    let runtime = tokio::runtime::Handle::current();
    let server = spawn_private_listener(
        listener,
        PrivateEndpointKind::Peer,
        Arc::new(EchoHandler),
        runtime,
    );
    let client = PeerClient::connect(&path).unwrap();
    let (result, _) = client.call("echo", json!({"path": true}), &[]).unwrap();
    assert_eq!(result["echo"]["path"], true);
    let raw = client.raw_conn();
    let link = PeerLink::new(raw.initial_peer().unwrap().pid, 0).unwrap();
    assert!(link.pidfd_dup().is_ok());
    let _ = server;
}

#[test]
fn send_fd_list_sends_an_envelope_packet() {
    let (left, right) = SeqPacket::pair().unwrap();
    let fd = memfd(b"x");
    crate::private::send_fd_list(&left, &[fd]).unwrap();
    let packet = right.recv().unwrap();
    assert_eq!(packet.payload, b"{}");
    assert_eq!(packet.fds.len(), 1);
    let id = crate::private::send_call(&left, "negotiate", json!({}), &[]).unwrap();
    let packet = right.recv().unwrap();
    let envelope = Envelope::parse(std::str::from_utf8(&packet.payload).unwrap()).unwrap();
    match envelope {
        Envelope::Call { id: got, .. } => assert_eq!(got, id),
        other => panic!("unexpected: {other:?}"),
    }
}
