# Developer entry points for grafton-vmix. Capture and live conformance
# targets reach a real vMix and never assume a host: set VMIX_HOST explicitly.
# See docs/simulator.md before driving a switcher.

CARGO ?= cargo
PYTHON ?= python3
VMIX_PORT ?= 8099
CAPTURE := $(PYTHON) scripts/vmix-capture.py

# The supported feature sets. This list governs the clippy, doc, test-features
# and msrv targets. The wasm, docs-rs, test-sim and package targets name their
# own flags, so a new feature set also needs a look at those.
FEATURE_SETS := none serde schemars ts-rs default sim all
flags_none := --no-default-features
flags_serde := --no-default-features --features serde
flags_schemars := --no-default-features --features schemars
flags_ts-rs := --no-default-features --features ts-rs
flags_default :=
flags_sim := --no-default-features --features sim
flags_all := --all-features

# The minimum supported Rust version, read from Cargo.toml.
MSRV := $(shell sed -n 's/^rust-version = "\(.*\)"$$/\1/p' Cargo.toml)

# The nightly that builds the docs as docs.rs does. CI sets NIGHTLY in
# .github/workflows/ci.yml, and that value wins over this default, so keep the
# two the same.
NIGHTLY ?= nightly-2026-12-01

define newline


endef

# Explicit driving mode for `make capture`: one of the script's drive flags.
VMIX_CAPTURE_MODE ?=
DRIVE_MODES := --drive --drive-events --drive-catalog --drive-cut-interrupt --drive-output-edges --edge-queries --drive-gaps --drive-volume-fades --drive-fenced-queries --drive-output-sources --drive-bus-inputs --drive-added-inputs --drive-xml-pushes
# Opt-in for live driving conformance; must be exactly 1.
VMIX_CONFORMANCE_DRIVE ?= 0

.DEFAULT_GOAL := help
.PHONY: help ci lint fmt-check clippy doc test test-features test-sim msrv wasm docs-rs deny package capture-readonly capture capture-contracts conform-readonly conform conform-fixture conform-outputs conform-contracts require-host require-output

help: ## List targets
	@echo "grafton-vmix targets:"
	@awk -F ':.*## ' '/^[a-z-]+:.*## / { printf "  %-18s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)
	@echo
	@echo "Live targets require VMIX_HOST (no default); captures also require a new"
	@echo "VMIX_CAPTURE_OUTPUT directory. Driving targets change switcher state: use a"
	@echo "disposable vMix only (docs/simulator.md)."

ci: lint test test-features msrv wasm ## Run the CI jobs lint, test, features, msrv and wasm (needs the MSRV toolchain and the wasm32 target from rustup)

lint: fmt-check clippy doc ## Formatting, then Clippy and rustdoc for every feature set

fmt-check: ## Check formatting
	$(CARGO) fmt --all -- --check

clippy: ## Clippy with warnings denied, for every feature set
	$(foreach set,$(FEATURE_SETS),$(CARGO) clippy --locked --all-targets $(flags_$(set)) -- -D warnings$(newline))

doc: ## Rustdoc with warnings denied, for every feature set
	$(foreach set,$(FEATURE_SETS),RUSTDOCFLAGS="-D warnings" $(CARGO) doc --locked --no-deps $(flags_$(set))$(newline))

test: ## Run every test with all features
	$(CARGO) test --locked --no-fail-fast --all-features

test-features: ## Run the tests of every feature set but `all` (`test` covers it)
	$(foreach set,$(filter-out all,$(FEATURE_SETS)),$(CARGO) test --locked --no-fail-fast $(flags_$(set))$(newline))

test-sim: ## Run the simulator unit, conformance, independence, binary and doc tests, and the capture tool self-test
	$(CARGO) test --locked --no-default-features --features sim --lib --bins
	$(CARGO) test --locked --no-default-features --features sim --test sim_conformance --test sim_operator_timeline --test sim_independence --test sim_cli
	$(CARGO) test --locked --no-default-features --features sim --doc
	$(PYTHON) scripts/vmix-capture.py --self-test

msrv: ## Build every feature set and run every test on the MSRV from Cargo.toml (install it with rustup first)
	$(foreach set,$(FEATURE_SETS),$(CARGO) +$(MSRV) check --locked --all-targets $(flags_$(set))$(newline))
	$(CARGO) +$(MSRV) test --locked --no-fail-fast --all-features

wasm: ## Check the runtime-free core for wasm32, bare and with every data feature (rustup target add wasm32-unknown-unknown)
	$(CARGO) check --locked --lib --target wasm32-unknown-unknown --no-default-features
	$(CARGO) check --locked --lib --target wasm32-unknown-unknown --no-default-features --features serde,schemars,ts-rs

docs-rs: ## Build the docs as docs.rs does, on the pinned nightly (install it with rustup first)
	RUSTDOCFLAGS="-D warnings --cfg docsrs" $(CARGO) +$(NIGHTLY) doc --locked --no-deps --all-features

deny: ## Check advisories, bans, licences and sources (needs cargo-deny)
	$(CARGO) deny check advisories bans licenses sources

package: ## Check the packaged file list, then build the package (cargo publish --dry-run)
	@set -eu; \
	list=$$(mktemp); trap 'rm -f "$$list"' EXIT; \
	$(CARGO) package --locked --list > "$$list"; \
	cat "$$list"; \
	status=0; \
	for required in src/sim/baseline.xml README.md CHANGELOG.md LICENSE-MIT LICENSE-APACHE; do \
		if ! grep -qxF -- "$$required" "$$list"; then \
			echo "error: the package is missing $$required" >&2; status=1; \
		fi; \
	done; \
	if grep -nE '^(tests|scripts|docs|\.github)/' "$$list"; then \
		echo "error: the package contains repository-only files (listed above)" >&2; status=1; \
	fi; \
	exit "$$status"
	$(CARGO) publish --locked --dry-run

require-host:
	@test -n "$(VMIX_HOST)" || { echo "Set VMIX_HOST to the vMix to use; there is no default" >&2; exit 1; }

require-output:
	@test -n "$(VMIX_CAPTURE_OUTPUT)" || { echo "Set VMIX_CAPTURE_OUTPUT to a new capture directory" >&2; exit 1; }
	@test ! -e "$(VMIX_CAPTURE_OUTPUT)" || { echo "VMIX_CAPTURE_OUTPUT $(VMIX_CAPTURE_OUTPUT) already exists; choose a new directory" >&2; exit 1; }

capture-readonly: require-host require-output ## Capture read-only evidence (VMIX_HOST, VMIX_CAPTURE_OUTPUT)
	$(CAPTURE) --host "$(VMIX_HOST)" --port "$(VMIX_PORT)" --output "$(VMIX_CAPTURE_OUTPUT)"

capture: require-host require-output ## Drive a disposable vMix (VMIX_HOST, VMIX_CAPTURE_OUTPUT, VMIX_CAPTURE_MODE)
	@test -n "$(filter $(DRIVE_MODES),$(VMIX_CAPTURE_MODE))" -a "$(words $(VMIX_CAPTURE_MODE))" = 1 || { echo "Set VMIX_CAPTURE_MODE to one explicit drive flag: $(DRIVE_MODES)" >&2; exit 1; }
	$(CAPTURE) --host "$(VMIX_HOST)" --port "$(VMIX_PORT)" --output "$(VMIX_CAPTURE_OUTPUT)" $(VMIX_CAPTURE_MODE)

# VMIX_PTZ_HELPER reaches the script through the environment, unexpanded by
# make, so a helper command keeps its own quoting.
capture-contracts: require-host require-output ## Capture the contract cases on a disposable vMix (VMIX_HOST, VMIX_CAPTURE_OUTPUT, VMIX_CONTRACTS_CONFIG, optional VMIX_PTZ_HELPER)
	@test -n "$(VMIX_CONTRACTS_CONFIG)" -a -f "$(VMIX_CONTRACTS_CONFIG)" || { echo "Set VMIX_CONTRACTS_CONFIG to the contract fixture configuration JSON file" >&2; exit 1; }
	$(CAPTURE) --host "$(VMIX_HOST)" --port "$(VMIX_PORT)" --output "$(VMIX_CAPTURE_OUTPUT)" --drive-contracts-config "$(VMIX_CONTRACTS_CONFIG)" $${VMIX_PTZ_HELPER:+--ptz-helper "$$VMIX_PTZ_HELPER"}

conform-readonly: require-host ## Compare a live vMix with the simulator, read-only (VMIX_HOST)
	VMIX_HOST="$(VMIX_HOST)" VMIX_PORT="$(VMIX_PORT)" $(CARGO) test --locked --no-default-features --features sim --test sim_conformance live_readonly_conformance -- --ignored --exact --nocapture

conform: require-host ## Drive, restore and replay on a disposable vMix (VMIX_HOST, VMIX_CONFORMANCE_DRIVE=1)
	@test "$(VMIX_CONFORMANCE_DRIVE)" = 1 || { echo "Live driving conformance requires VMIX_CONFORMANCE_DRIVE=1 on a disposable vMix" >&2; exit 1; }
	VMIX_HOST="$(VMIX_HOST)" VMIX_PORT="$(VMIX_PORT)" VMIX_CONFORMANCE_DRIVE=1 $(CARGO) test --locked --no-default-features --features sim --test sim_conformance live_driving_conformance -- --ignored --exact --nocapture

conform-fixture: require-host ## Drive the title and stinger fixture scenarios on a disposable vMix (VMIX_HOST, VMIX_CONFORMANCE_DRIVE=1, VMIX_FIXTURE_DRIVE_CONFIG)
	@test "$(VMIX_CONFORMANCE_DRIVE)" = 1 || { echo "Live driving conformance requires VMIX_CONFORMANCE_DRIVE=1 on a disposable vMix" >&2; exit 1; }
	@test -n "$(VMIX_FIXTURE_DRIVE_CONFIG)" || { echo "Set VMIX_FIXTURE_DRIVE_CONFIG to the fixture configuration JSON file" >&2; exit 1; }
	VMIX_HOST="$(VMIX_HOST)" VMIX_PORT="$(VMIX_PORT)" VMIX_CONFORMANCE_DRIVE=1 VMIX_FIXTURE_DRIVE_CONFIG="$(VMIX_FIXTURE_DRIVE_CONFIG)" $(CARGO) test --locked --no-default-features --features sim --test sim_conformance live_fixture_conformance -- --ignored --exact --nocapture

conform-outputs: require-host ## Drive the output edges on a disposable vMix (VMIX_HOST, VMIX_CONFORMANCE_DRIVE=1, optional VMIX_STREAMING_UNCONFIGURED=1)
	@test "$(VMIX_CONFORMANCE_DRIVE)" = 1 || { echo "Live driving conformance requires VMIX_CONFORMANCE_DRIVE=1 on a disposable vMix" >&2; exit 1; }
	VMIX_HOST="$(VMIX_HOST)" VMIX_PORT="$(VMIX_PORT)" VMIX_CONFORMANCE_DRIVE=1 VMIX_STREAMING_UNCONFIGURED="$(or $(VMIX_STREAMING_UNCONFIGURED),0)" $(CARGO) test --locked --no-default-features --features sim --test sim_conformance live_output_conformance -- --ignored --exact --nocapture

conform-contracts: ## Replay a saved contract capture offline (VMIX_CAPTURE_INPUT)
	@test -n "$(VMIX_CAPTURE_INPUT)" -a -d "$(VMIX_CAPTURE_INPUT)" || { echo "Set VMIX_CAPTURE_INPUT to an existing capture directory" >&2; exit 1; }
	VMIX_CAPTURE_INPUT="$(VMIX_CAPTURE_INPUT)" $(CARGO) test --locked --no-default-features --features sim --test sim_conformance contract_capture::replay_saved_contract_capture -- --ignored --exact --nocapture
