//! Local `SOCK_SEQPACKET` transport with `SCM_RIGHTS` and per-message
//! credential checks (C-222 and C-35).

use std::fs;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::FileTypeExt;
use std::path::Path;

use nix::sys::socket::sockopt::{PassCred, PeerCredentials};
use nix::sys::socket::{
    accept4, bind, connect, getsockopt, listen, recvmsg, sendmsg, setsockopt, socket, socketpair,
    AddressFamily, Backlog, ControlMessage, ControlMessageOwned, MsgFlags, SockFlag, SockType,
    SockaddrLike, UnixAddr,
};

use crate::protocol::{PortalError, PortalResult, Reason, MAX_MESSAGE_BYTES};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerIdentity {
    pub pid: u32,
    pub uid: u32,
    pub gid: u32,
}

#[derive(Debug)]
pub struct ReceivedPacket {
    pub payload: Vec<u8>,
    pub fds: Vec<OwnedFd>,
    pub credentials: Option<PeerIdentity>,
}

pub struct SeqPacket {
    fd: OwnedFd,
}

impl SeqPacket {
    pub fn pair() -> io::Result<(SeqPacket, SeqPacket)> {
        let (left, right) = socketpair(
            AddressFamily::Unix,
            SockType::SeqPacket,
            None,
            SockFlag::SOCK_CLOEXEC,
        )
        .map_err(io::Error::from)?;
        let left = SeqPacket { fd: left };
        let right = SeqPacket { fd: right };
        left.enable_passcred()?;
        right.enable_passcred()?;
        Ok((left, right))
    }

    pub fn connect(path: &str) -> io::Result<SeqPacket> {
        let fd = socket(
            AddressFamily::Unix,
            SockType::SeqPacket,
            SockFlag::SOCK_CLOEXEC,
            None,
        )
        .map_err(io::Error::from)?;
        let address = UnixAddr::new(path).map_err(io::Error::from)?;
        connect(fd.as_raw_fd(), &address).map_err(io::Error::from)?;
        let packet = SeqPacket { fd };
        packet.enable_passcred()?;
        Ok(packet)
    }

    pub fn bind_listener(path: &str) -> io::Result<SeqPacketListener> {
        if Path::new(path).exists() {
            let metadata = fs::symlink_metadata(path)?;
            if !metadata.file_type().is_socket() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "listener path exists and is not a socket",
                ));
            }
            fs::remove_file(path)?;
        }
        let fd = socket(
            AddressFamily::Unix,
            SockType::SeqPacket,
            SockFlag::SOCK_CLOEXEC,
            None,
        )
        .map_err(io::Error::from)?;
        let address = UnixAddr::new(path).map_err(io::Error::from)?;
        bind(fd.as_raw_fd(), &address).map_err(io::Error::from)?;
        listen(&fd, Backlog::new(16).map_err(io::Error::from)?).map_err(io::Error::from)?;
        Ok(SeqPacketListener {
            fd,
            path: path.to_string(),
        })
    }

    pub fn from_owned(fd: OwnedFd) -> io::Result<Self> {
        let packet = SeqPacket { fd };
        packet.enable_passcred()?;
        Ok(packet)
    }

    fn enable_passcred(&self) -> io::Result<()> {
        setsockopt(&self.fd, PassCred, &true).map_err(io::Error::from)
    }

    pub fn initial_peer(&self) -> io::Result<PeerIdentity> {
        let credentials = getsockopt(&self.fd, PeerCredentials).map_err(io::Error::from)?;
        Ok(PeerIdentity {
            pid: credentials.pid() as u32,
            uid: credentials.uid(),
            gid: credentials.gid(),
        })
    }

    /// Sends one JSON payload and at most the fds that the operation's
    /// `handle_kind` declares.
    pub fn send(&self, payload: &[u8], fds: &[RawFd]) -> PortalResult<()> {
        if payload.is_empty() || payload.len() > MAX_MESSAGE_BYTES {
            return Err(PortalError::new(Reason::ResourceLimit));
        }
        let iov = [IoSlice::new(payload)];
        let cmsgs: Vec<ControlMessage<'_>> = if fds.is_empty() {
            Vec::new()
        } else {
            vec![ControlMessage::ScmRights(fds)]
        };
        let sent = sendmsg::<()>(
            self.fd.as_raw_fd(),
            &iov,
            &cmsgs,
            MsgFlags::MSG_NOSIGNAL,
            None,
        )
        .map_err(|_| PortalError::new(Reason::AuthorityUnavailable))?;
        if sent != payload.len() {
            return Err(PortalError::new(Reason::ResourceLimit));
        }
        Ok(())
    }

    /// Receives one packet and verifies that every message still comes from
    /// the process that established the connection.
    pub fn recv(&self) -> PortalResult<ReceivedPacket> {
        let expected = self
            .initial_peer()
            .map_err(|_| PortalError::new(Reason::Unauthenticated))?;
        let mut buffer = vec![0u8; MAX_MESSAGE_BYTES];
        let (byte_count, flags, fds, credentials) = {
            let mut cmsg_buffer = nix::cmsg_space!([RawFd; 16], libc::ucred);
            let mut iov = [IoSliceMut::new(&mut buffer)];
            let message = recvmsg::<()>(
                self.fd.as_raw_fd(),
                &mut iov,
                Some(&mut cmsg_buffer),
                MsgFlags::MSG_CMSG_CLOEXEC,
            )
            .map_err(|error| {
                if error == nix::errno::Errno::EAGAIN || error == nix::errno::Errno::EWOULDBLOCK {
                    PortalError::new(Reason::NotReady)
                } else {
                    PortalError::new(Reason::AuthorityUnavailable)
                }
            })?;
            let mut fds = Vec::new();
            let mut credentials = None;
            for cmsg in message
                .cmsgs()
                .map_err(|_| PortalError::new(Reason::ResourceLimit))?
            {
                match cmsg {
                    ControlMessageOwned::ScmRights(raw_fds) => {
                        for raw in raw_fds {
                            let owned = unsafe { OwnedFd::from_raw_fd(raw) };
                            fds.push(owned);
                        }
                    }
                    ControlMessageOwned::ScmCredentials(cred) => {
                        credentials = Some(PeerIdentity {
                            pid: cred.pid() as u32,
                            uid: cred.uid(),
                            gid: cred.gid(),
                        });
                    }
                    _ => {}
                }
            }
            (message.bytes, message.flags, fds, credentials)
        };
        if byte_count == 0 {
            return Err(PortalError::new(Reason::AuthorityUnavailable));
        }
        if flags.contains(MsgFlags::MSG_TRUNC) || flags.contains(MsgFlags::MSG_CTRUNC) {
            return Err(PortalError::new(Reason::ResourceLimit));
        }
        let sender = credentials.ok_or_else(|| PortalError::new(Reason::Unauthenticated))?;
        if sender.pid != expected.pid || sender.uid != expected.uid || sender.gid != expected.gid {
            return Err(PortalError::new(Reason::Unauthenticated));
        }
        buffer.truncate(byte_count);
        Ok(ReceivedPacket {
            payload: buffer,
            fds,
            credentials: Some(sender),
        })
    }

    pub fn try_clone(&self) -> io::Result<SeqPacket> {
        let cloned = self.fd.try_clone()?;
        Ok(SeqPacket { fd: cloned })
    }

    pub fn raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

impl AsFd for SeqPacket {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

#[derive(Debug)]
pub struct SeqPacketListener {
    fd: OwnedFd,
    path: String,
}

impl SeqPacketListener {
    pub fn bind_listener(path: &str) -> io::Result<SeqPacketListener> {
        SeqPacket::bind_listener(path)
    }

    pub fn accept(&self) -> io::Result<SeqPacket> {
        let raw = accept4(self.fd.as_raw_fd(), SockFlag::SOCK_CLOEXEC).map_err(io::Error::from)?;
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        SeqPacket::from_owned(fd)
    }

    pub fn path(&self) -> &str {
        &self.path
    }
}

impl Drop for SeqPacketListener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Duplicate the peer's live process reference as a pidfd. The backend does
/// not accept a pid supplied by the peer.
pub fn pidfd_for(pid: u32) -> io::Result<OwnedFd> {
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0u32) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(raw as RawFd) })
}

pub fn credentials_of(fd: RawFd) -> io::Result<PeerIdentity> {
    let mut value = MaybeUninit::<libc::ucred>::zeroed();
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            value.as_mut_ptr().cast(),
            &mut length,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    let credentials = unsafe { value.assume_init() };
    Ok(PeerIdentity {
        pid: credentials.pid as u32,
        uid: credentials.uid,
        gid: credentials.gid,
    })
}

pub fn socket_address_is_valid(path: &str) -> bool {
    if path.is_empty() || path.len() > 107 || !path.starts_with('/') {
        return false;
    }
    let Ok(address) = UnixAddr::new(path) else {
        return false;
    };
    address.len() > 0
}
