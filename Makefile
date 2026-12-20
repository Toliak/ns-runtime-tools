TMPDIR := $(CURDIR)/.tmp
CARGO ?= cargo
UV ?= uv

.PHONY: build test

build:
	mkdir -p "$(TMPDIR)"
	TMPDIR="$(TMPDIR)" $(CARGO) build --workspace

test:
	mkdir -p "$(TMPDIR)"
	TMPDIR="$(TMPDIR)" $(CARGO) test --workspace
	TMPDIR="$(TMPDIR)" PODMAN_LIVE_E2E=1 $(UV) run --project tests pytest -q -s tests
	TMPDIR="$(TMPDIR)" $(UV) run --project tests ruff check tests
	TMPDIR="$(TMPDIR)" $(UV) run --project tests ruff format --check tests
