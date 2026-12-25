CARGO ?= cargo
PREFIX ?= /usr
DESTDIR ?=

.PHONY: build release test check fmt coverage install

build:
	$(CARGO) build --locked

release:
	$(CARGO) build --release --locked

test:
	$(CARGO) test --locked

fmt:
	$(CARGO) fmt --all

check:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --all-targets --locked -- -D warnings

coverage:
	mkdir -p target/coverage
	$(CARGO) llvm-cov --lib --bins --locked --lcov --output-path target/coverage/lcov.info
	python3 scripts/check-production-coverage.py target/coverage/lcov.info 80

install: release
	install -Dm755 target/release/xdg-desktop-portal-luwe \
		$(DESTDIR)$(PREFIX)/bin/xdg-desktop-portal-luwe
	install -Dm644 packaging/portal/org.freedesktop.impl.portal.Luwe.portal \
		$(DESTDIR)$(PREFIX)/share/xdg-desktop-portal/portals/org.freedesktop.impl.portal.Luwe.portal
	install -Dm644 packaging/dbus/org.freedesktop.impl.portal.Luwe.service \
		$(DESTDIR)$(PREFIX)/share/dbus-1/services/org.freedesktop.impl.portal.Luwe.service
	install -Dm644 packaging/systemd/xdg-desktop-portal-luwe.service \
		$(DESTDIR)$(PREFIX)/lib/systemd/user/xdg-desktop-portal-luwe.service
