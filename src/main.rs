//! Daemon entry: connect the backend role, listen for private peers, publish
//! the recording close-readback listener, and serve the standard impl portal.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use luwe_portal::authority::{current_contexts, production_world};
use luwe_portal::private::{spawn_private_listener, PrivateEndpointKind};
use luwe_portal::protocol::{Endpoint, Id};
use luwe_portal::transport::SeqPacketListener;
use luwe_portal::{dbus, DEFAULT_AUTHORITY_SOCKET};

fn runtime_directory() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("luwe-portal")
}

fn socket_path(env_key: &str, directory: &Path, default_name: &str) -> String {
    if let Ok(value) = std::env::var(env_key) {
        if !value.is_empty() {
            return value;
        }
    }
    directory.join(default_name).to_string_lossy().to_string()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let authority_socket = std::env::var("LUWE_PORTAL_AUTHORITY_SOCKET")
        .unwrap_or_else(|_| DEFAULT_AUTHORITY_SOCKET.to_string());
    let directory = runtime_directory();
    std::fs::create_dir_all(&directory)?;
    let _ = std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700));
    let peer_socket = socket_path("LUWE_PORTAL_PEER_SOCKET", &directory, "backend.sock");
    let recording_socket = socket_path(
        "LUWE_PORTAL_RECORDING_BACKEND_SOCKET",
        &directory,
        "recording-backend.sock",
    );
    if let Some(parent) = Path::new(&peer_socket).parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Some(parent) = Path::new(&recording_socket).parent() {
        std::fs::create_dir_all(parent)?;
    }

    let production = production_world(&authority_socket)?;
    let backend = production.backend.clone();
    let handle = tokio::runtime::Handle::current();
    let peer_listener = SeqPacketListener::bind_listener(&peer_socket)?;
    let recording_listener = SeqPacketListener::bind_listener(&recording_socket)?;
    spawn_private_listener(
        peer_listener,
        PrivateEndpointKind::Peer,
        backend.clone(),
        handle.clone(),
    );
    spawn_private_listener(
        recording_listener,
        PrivateEndpointKind::RecordingBackend,
        backend.clone(),
        handle,
    );

    if let Ok(contexts) = current_contexts(&production.authority).await {
        for context in contexts {
            let endpoint = Endpoint {
                socket_path: recording_socket.clone(),
                generation: Id::new_random(),
            };
            if let Err(error) = backend.publish_recording_backend(&context, endpoint).await {
                eprintln!("recording_backend publication unavailable for context: {error}");
            }
        }
    } else {
        eprintln!("portal authority unavailable; requests will fail closed until it recovers");
    }

    let connection = zbus::Connection::session().await?;
    dbus::serve(connection, backend).await?;

    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_directory_uses_the_user_runtime_dir_with_a_tmp_fallback() {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        assert_eq!(runtime_directory(), base.join("luwe-portal"));
    }

    #[test]
    fn socket_path_falls_back_to_the_runtime_directory_by_default() {
        let path = socket_path(
            "LUWE_PORTAL_TEST_UNSET_SOCKET_PATH_KEY",
            Path::new("/run/luwe/portal"),
            "backend.sock",
        );
        assert_eq!(path, "/run/luwe/portal/backend.sock");
    }
}
