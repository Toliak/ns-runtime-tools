TMPDIR := $(CURDIR)/.tmp
CARGO ?= cargo
UV ?= uv
ARCHES ?= amd64 arm64
DIST ?= dist
VERSION ?= dev

.PHONY: build release verify-static unit-test lint e2e test

build:
	mkdir -p "$(TMPDIR)"
	TMPDIR="$(TMPDIR)" $(CARGO) build --workspace

unit-test:
	mkdir -p "$(TMPDIR)"
	TMPDIR="$(TMPDIR)" $(CARGO) test --workspace

lint:
	mkdir -p "$(TMPDIR)"
	TMPDIR="$(TMPDIR)" $(UV) run --project tests ruff check tests
	TMPDIR="$(TMPDIR)" $(UV) run --project tests ruff format --check tests

e2e:
	mkdir -p "$(TMPDIR)"
	TMPDIR="$(TMPDIR)" PODMAN_LIVE_E2E=1 $(UV) run --project tests pytest -q -s tests

release:
	@mkdir -p "$(TMPDIR)" "$(DIST)"
	@set -eu; \
	for arch in $(ARCHES); do \
		case "$$arch" in \
			amd64) target=x86_64-unknown-linux-musl ;; \
			arm64) target=aarch64-unknown-linux-musl ;; \
			*) echo "unsupported arch: $$arch" >&2; exit 1 ;; \
		esac; \
		TMPDIR="$(TMPDIR)" $(CARGO) build --locked --release --target "$$target" --workspace; \
		release="target/$$target/release"; \
		for bin in nsmount podman-live; do \
			cp "$$release/$$bin" "$(DIST)/$$bin-$(VERSION)-linux-$$arch"; \
		done; \
	done

verify-static:
	@set -eu; \
	found=0; \
	for file in "$(DIST)"/*; do \
		[ -f "$$file" ] || continue; \
		found=1; \
		info=$$(file -b "$$file"); \
		case "$$file" in \
			*-linux-amd64) \
				case "$$info" in \
					*x86-64*|*X86-64*) ;; \
					*) echo "$$file has unexpected architecture: $$info" >&2; exit 1 ;; \
				esac ;; \
			*-linux-arm64) \
				case "$$info" in \
					*aarch64*|*AArch64*) ;; \
					*) echo "$$file has unexpected architecture: $$info" >&2; exit 1 ;; \
				esac ;; \
			*) echo "unexpected dist file: $$file" >&2; exit 1 ;; \
		esac; \
		case "$$info" in \
			*"statically linked"*|*"static-pie linked"*) ;; \
			*) echo "$$file is not statically linked: $$info" >&2; exit 1 ;; \
		esac; \
	done; \
	if [ "$$found" -eq 0 ]; then \
		echo "no binaries found under $(DIST)" >&2; \
		exit 1; \
	fi

test:
	mkdir -p "$(TMPDIR)"
	TMPDIR="$(TMPDIR)" $(CARGO) test --workspace
	TMPDIR="$(TMPDIR)" PODMAN_LIVE_E2E=1 $(UV) run --project tests pytest -q -s tests
	TMPDIR="$(TMPDIR)" $(UV) run --project tests ruff check tests
	TMPDIR="$(TMPDIR)" $(UV) run --project tests ruff format --check tests
