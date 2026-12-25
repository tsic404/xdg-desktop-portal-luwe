# xdg-desktop-portal-luwe

`xdg-desktop-portal-luwe` is the XDG Desktop Portal backend for LUWE. It serves
file selection, screenshots, and authorized screen sharing to applications in a
verified login; applications keep using the standard portal front end.

## Where it sits

- Called by applications through the standard XDG Desktop Portal front end, so
  an application's own "open file", "take screenshot", or "share window" action
  remains the entry point. There is no separate portal console to browse other
  seats.
- Asks Seatloom for the actual capture, window, and input authority; a portal
  request does not add permission that the backend or the user did not grant.
- Keeps a sharing session local to the machine and ends it when its window
  closes or the user stops sharing.

## Design intent

- Deliver only the object the user selected. Cancelling a request or receiving
  it from a window that is no longer valid produces no delivery.
- Treat a screenshot as one delivery: it grants no ongoing capture and no
  remote input.
- Keep a continuous capture inside the approved range, and stop delivering new
  frames after revocation instead of falling back to a wider capture such as the
  whole screen.
- Report an interrupted or unverified close as such rather than claiming that a
  share has stopped.

## What it will not do

- Replace the public portal standard, act as a standalone desktop viewer, grant
  applications access to host directories, or perform remote network login.
- Forward a stale parent window to another login, widen a selected window into
  the full screen, or return new results after a request was cancelled.
- Inherit an application's sharing authorization from the remote desktop
  settings.

## Status

**Implemented backend.** This repository is the Rust implementation of the
frozen design at
`tsic/luwe-design@5ef16e4e801fca17c3f07f0b123a1d3348783b50`
(`xdg-desktop-portal-luwe/` and `luwe-shell/design/login-input-v1.md`). The
authoritative behavior remains the design repository; this repository does not
modify it.

The daemon exposes the standard `org.freedesktop.impl.portal` interfaces on
`org.freedesktop.impl.portal.Luwe` at `/org/freedesktop/portal/desktop`:

- `FileChooser` — OpenFile, SaveFile and SaveFiles over the trusted prompt and
  the Files control provider; only the selected object's URI and requested
  access intent are returned.
- `Screenshot` v3 — one confirmed window capture, one stored image URI, and no
  persistent session, input or wider target.
- `ScreenCast` v6 — single-window source selection (`types=2`, `multiple=false`,
  `persist_mode=0`, hidden cursor), consent and capability negotiation, and a
  restricted PipeWire delivery handshake through the portal front end.
- `RemoteDesktop` v2 — device selection as intent only; Start supports the
  combined same-session window-capture flow with independent input consent,
  `ConnectToEIS` and standard `Notify*` input forwarding.

Private `org.luwe.portal.effects` 1.0 channels connect the backend to Seatloom,
the domain host, media service and portal front end. They implement C-35–C-39,
C-221/C-222, identity/parent binding, per-writer close evidence, the C-38 share
projection and per-row stop. No LUWE methods are added to the application
surface.

## Design map

| Frozen design | Implementation | Named tests |
| --- | --- | --- |
| C-10, C-11, C-12, C-16, C-17, C-33, C-34 | `src/backend.rs`, `src/files.rs`, `src/screenshot.rs`, `src/screencast.rs`, `src/remote_desktop.rs`, `src/shares.rs` | `backend_tests`, `files_tests`, `screenshot_tests`, `screencast_tests`, `remote_desktop_tests`, `shares_tests` |
| C-35 original call, unique attachment and parent | `src/backend.rs::bind_call`, `src/authority.rs`, `src/protocol.rs`, `src/transport.rs` | `backend_tests::ambiguous_route_claims_are_rejected_without_prompting`, `authority_tests::unix_frontend_host_and_media_adapters_verify_peers_and_forward_messages` |
| C-36 trusted selection and consent | `src/backend.rs::run_prompt`, `src/files.rs`, `src/screenshot.rs`, `src/screencast.rs`, `src/remote_desktop.rs` | `files_tests::consent_echo_mismatch_and_expired_consent_fail_without_delivery`, `screenshot_tests::repointed_or_expired_consent_never_captures`, `screencast_tests::single_window_app_share_returns_only_the_approved_node_and_exposes_viewing_row` |
| C-37 limited capture, media and delivery | `src/screenshot.rs`, `src/screencast.rs`, `src/authority.rs`, `src/screenshot.rs::SystemStillStore` | `screenshot_tests::one_confirmed_screenshot_delivers_one_uri_and_creates_no_ongoing_effect`, `screencast_tests::media_preparing_a_node_outside_the_confirmed_window_fails_and_stops_capture`, `screencast_tests::open_remote_report_delivery_and_abort_follow_the_frontend_protocol` |
| C-38 share projection, indicators and per-row stop | `src/shares.rs`, `src/backend.rs::refresh_effect`, `src/backend.rs::publish_share_update` | `shares_tests::share_rows_do_not_appear_until_the_first_frame_is_published_then_stream_continuously`, `shares_tests::stop_share_merges_both_writer_proofs_and_is_idempotent_for_the_same_grant`, `shares_tests::a_broken_share_subscription_seals_its_indicator_dependent_share` |
| C-39 independent input gates and combined control | `src/remote_desktop.rs`, `src/shares.rs` | `remote_desktop_tests::pure_input_remote_desktop_start_is_unsupported_without_prompt_or_effect`, `remote_desktop_tests::combined_session_confirms_video_then_input_bits`, `remote_desktop_tests::connect_to_eis_is_single_use_and_requires_live_prepared_gates` |
| C-221/C-222 local capture readback and private framing | `src/transport.rs`, `src/private.rs`, `src/protocol.rs`, `src/screencast.rs::handle_recording_backend_private`, `src/backend.rs::publish_recording_backend` | `protocol_tests`, `transport_tests`, `private_tests`, `screencast_tests::local_recording_allows_one_delivered_connection_and_serves_recorder_readback`, `backend_tests::publish_recording_backend_uses_the_current_screencast_route_generation` |
| AC-16, AC-17, AC-19, AC-30, AC-41, AC-42, AC-54, AC-55 | `src/dbus.rs`, `src/backend.rs`, `src/files.rs`, `src/screenshot.rs`, `src/screencast.rs`, `src/remote_desktop.rs`, `src/shares.rs` | `dbus_tests`, plus the behavior-named test modules above |

## Build, test and coverage

Rust 1.80 or newer and a `dbus-daemon` for the private-bus interface tests:

```sh
cargo build --locked
cargo test --locked
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
make coverage
```

`make coverage` runs `cargo llvm-cov --lib --bins --locked` and gates production
source line coverage (excluding `*_tests.rs` and the test-only `test_support.rs`
harness) at 80%. The raw LCOV report is written to
`target/coverage/lcov.info`. `.github/workflows/ci.yml` runs the same format,
lint, test and coverage steps on pull requests and pushes.

## Run and install

`make install` installs the binary, the `.portal` descriptor, the session-bus
activation file and the user unit under `PREFIX` (default `/usr`); the Arch
testing package is in `packaging/arch/PKGBUILD`. The daemon expects:

- `LUWE_PORTAL_AUTHORITY_SOCKET` (default
  `/run/luwe/shell-input/authority.sock`) for the Seatloom source-registration
  connection;
- `LUWE_PORTAL_PEER_SOCKET` (default
  `$XDG_RUNTIME_DIR/luwe-portal/backend.sock`) for the private peer endpoint;
- `LUWE_PORTAL_RECORDING_BACKEND_SOCKET` (default
  `$XDG_RUNTIME_DIR/luwe-portal/recording-backend.sock`) for C-221 close
  readback.

The runtime deployment must select this backend for the standard portal
interfaces and provide the Seatloom authority, domain host, media service and
trusted prompt surface. Unit tests use contract-boundary fixtures and a private
`dbus-daemon`; real deployment D/U evidence remains with QA on the official
package.

## Unverified scope

- Unit tests cover the backend rules, private protocol framing, peer adapters
  and the standard D-Bus interface surface, but do not exercise a live Seatloom
  domain host, media service, trusted surface or real PipeWire consumer.
- The `.portal`, D-Bus activation and systemd packaging files are install inputs;
  installation and portal selection are verified in deployment, not by the
  unit-test suite.
- UI pages, states and interaction copy are authored separately under the
  `ui-ux` design work; this repository does not contain a desktop viewer or
  remote network login.

## Contributing

There is no separate contribution guide or security policy yet; open an issue
here for now. No license has been declared.
