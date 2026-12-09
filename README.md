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

**Design only.** This repository contains no code, no build, no package, and no
release, so there is nothing to install or call yet. The authoritative behavior
is the design in the project design repository (`tsic/lume-design`, private;
ask a maintainer for access), under `xdg-desktop-portal-luwe/`:

- `01-scope.md` — position, goals, scope, and forbidden behavior.
- `design/contracts.md` and `design/modules.md` — external contracts and module
  responsibilities.
- `usage/scenarios.md` and `usage/prototype.md` — the chooser, screenshot, and
  shared-window states.
- `verification/criteria.md` and `verification/uat.md` — acceptance criteria and
  user acceptance steps.

## Contributing

There is no contribution guide, test suite, release process, or security
policy published yet; open an issue here for now. No license has been declared.
