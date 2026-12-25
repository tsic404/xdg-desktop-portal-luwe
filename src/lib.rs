//! `xdg-desktop-portal-luwe` implements the standard
//! `org.freedesktop.impl.portal.*` backend for a verified LUWE login.
//!
//! The frozen design is `tsic/luwe-design`:
//! `xdg-desktop-portal-luwe/design/contracts.md`,
//! `xdg-desktop-portal-luwe/design/managed-effects-v1.md`, and
//! `luwe-shell/design/login-input-v1.md` C-221/C-222.

pub mod authority;
pub mod backend;
pub mod dbus;
pub mod files;
pub mod private;
pub mod protocol;
pub mod remote_desktop;
pub mod screencast;
pub mod screenshot;
pub mod shares;
pub mod transport;
pub mod world;

#[cfg(test)]
mod authority_tests;
#[cfg(test)]
mod backend_tests;
#[cfg(test)]
mod dbus_tests;
#[cfg(test)]
mod files_tests;
#[cfg(test)]
mod private_tests;
#[cfg(test)]
mod protocol_tests;
#[cfg(test)]
mod remote_desktop_tests;
#[cfg(test)]
mod screencast_tests;
#[cfg(test)]
mod screenshot_tests;
#[cfg(test)]
mod shares_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod transport_tests;

pub const BACKEND_BUS_NAME: &str = "org.freedesktop.impl.portal.Luwe";
pub const BACKEND_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
pub const DEFAULT_AUTHORITY_SOCKET: &str = "/run/luwe/shell-input/authority.sock";
