use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd};

use crate::protocol::Reason;
use crate::test_support::memfd;
use crate::transport::{
    credentials_of, pidfd_for, socket_address_is_valid, SeqPacket, SeqPacketListener,
};

#[test]
fn socket_pair_passes_payload_fds_and_credentials() {
    let (left, right) = SeqPacket::pair().unwrap();
    let fd = memfd(b"payload-bytes");
    let raw = fd.as_raw_fd();
    left.send(b"hello", &[raw]).unwrap();
    let received = right.recv().unwrap();
    assert_eq!(received.payload, b"hello");
    assert_eq!(received.fds.len(), 1);
    let credentials = received.credentials.unwrap();
    assert_eq!(credentials.pid, std::process::id());
    assert_eq!(credentials.uid, unsafe { libc::getuid() });
    let mut received_file = std::fs::File::from(received.fds.into_iter().next().unwrap());
    let mut text = String::new();
    received_file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "payload-bytes");
}

#[test]
fn send_rejects_empty_and_oversized_packets() {
    let (left, _right) = SeqPacket::pair().unwrap();
    assert_eq!(
        left.send(&[], &[]).unwrap_err().reason,
        Reason::ResourceLimit
    );
    let oversized = vec![b'a'; crate::protocol::MAX_MESSAGE_BYTES + 1];
    assert_eq!(
        left.send(&oversized, &[]).unwrap_err().reason,
        Reason::ResourceLimit
    );
}

#[test]
fn closing_the_peer_reports_authority_unavailable() {
    let (left, right) = SeqPacket::pair().unwrap();
    drop(right);
    assert_eq!(
        left.recv().unwrap_err().reason,
        Reason::AuthorityUnavailable
    );
}

#[test]
fn listener_accepts_a_peer_and_drop_removes_the_socket_path() {
    let path = std::env::temp_dir()
        .join(format!("luwe-portal-test-{}.sock", std::process::id()))
        .to_string_lossy()
        .to_string();
    let _ = std::fs::remove_file(&path);
    let listener = SeqPacketListener::bind_listener(&path).unwrap();
    let server_path = path.clone();
    let server = std::thread::spawn(move || {
        let accepted = listener.accept().unwrap();
        let packet = accepted.recv().unwrap();
        accepted.send(&packet.payload, &[]).unwrap();
    });
    let client = SeqPacket::connect(&server_path).unwrap();
    let initial = client.initial_peer().unwrap();
    assert_eq!(initial.pid, std::process::id());
    client.send(b"ping", &[]).unwrap();
    let reply = client.recv().unwrap();
    assert_eq!(reply.payload, b"ping");
    server.join().unwrap();
    assert!(!std::path::Path::new(&server_path).exists());
}

#[test]
fn bind_listener_refuses_to_replace_a_regular_file() {
    let path = std::env::temp_dir().join(format!("luwe-portal-reg-{}.sock", std::process::id()));
    std::fs::write(&path, b"not a socket").unwrap();
    let error = SeqPacketListener::bind_listener(&path.to_string_lossy()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn helper_probes_return_process_identity_and_valid_addresses() {
    let (left, _right) = SeqPacket::pair().unwrap();
    let credentials = credentials_of(left.raw_fd()).unwrap();
    assert_eq!(credentials.pid, std::process::id());
    let initial = left.initial_peer().unwrap();
    assert_eq!(credentials, initial);
    let cloned = left.try_clone().unwrap();
    assert_eq!(cloned.initial_peer().unwrap(), initial);
    let pidfd: OwnedFd = pidfd_for(std::process::id()).unwrap();
    assert!(pidfd.as_raw_fd() >= 0);
    assert!(socket_address_is_valid("/run/luwe/test.sock"));
    assert!(!socket_address_is_valid(""));
}
