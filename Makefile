# Contributor and CI checks for grafton-vmix.

CARGO ?= cargo
VMIX_PORT ?= 8099

# The supported feature sets. This list governs the clippy, doc, test-features
# and msrv targets. The wasm, docs-rs, test-sim and package targets name their
# own flags, so a new feature set also needs a look at those.
FEATURE_SETS := none serde schemars ts-rs default sim mcp mcp-http all
flags_none := --no-default-features
flags_serde := --no-default-features --features serde
flags_schemars := --no-default-features --features schemars
flags_ts-rs := --no-default-features --features ts-rs
flags_default :=
flags_sim := --no-default-features --features sim
flags_mcp := --no-default-features --features mcp
flags_mcp-http := --no-default-features --features mcp-http
flags_all := --all-features

# The minimum supported Rust version, read from Cargo.toml.
MSRV := $(shell sed -n 's/^rust-version = "\(.*\)"$$/\1/p' Cargo.toml)

# The nightly that builds the docs as docs.rs does. CI sets NIGHTLY in
# .github/workflows/ci.yml, and that value wins over this default, so keep the
# two the same.
NIGHTLY ?= nightly-2026-12-01

# The only corpus files needed by the unit tests shipped with the crate.
PACKAGE_FIXTURES := tests/corpus/29.0.0.47/disposable-catalog-20261123/baseline.xml \
	tests/corpus/29.0.0.47/media-title-stinger-20261123/baseline.xml

define newline


endef

.DEFAULT_GOAL := help
.PHONY: help ci lint fmt-check clippy doc test test-features test-sim msrv wasm docs-rs deny package conform-readonly conform-contracts

help: ## List targets
	@echo "grafton-vmix targets:"
	@awk -F ':.*## ' '/^[a-z-]+:.*## / { printf "  %-18s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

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

test-sim: ## Run the simulator unit, conformance, independence, binary and doc tests
	$(CARGO) test --locked --no-default-features --features sim --lib --bins
	$(CARGO) test --locked --no-default-features --features sim --test sim_conformance --test sim_operator_timeline --test sim_independence --test sim_cli
	$(CARGO) test --locked --no-default-features --features sim --doc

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
	$(CARGO) package --locked --all-features --list > "$$list"; \
	cat "$$list"; \
	status=0; \
	for required in src/sim/baseline.xml src/mcp/mod.rs src/mcp/workflow.md \
		src/bin/grafton-vmix-mcp.rs examples/mcp.rs examples/mcp_http.rs \
		README.md RELEASE_NOTES.md LICENSE-MIT LICENSE-APACHE $(PACKAGE_FIXTURES); do \
		if ! grep -qxF -- "$$required" "$$list"; then \
			echo "error: the package is missing $$required" >&2; status=1; \
		fi; \
	done; \
	if grep -vFx $(foreach fixture,$(PACKAGE_FIXTURES),-e '$(fixture)') "$$list" | \
		grep -Ev '^(src/.+|examples/.+|\.cargo_vcs_info\.json|Cargo\.(lock|toml|toml\.orig)|README\.md|RELEASE_NOTES\.md|LICENSE-(MIT|APACHE))$$'; then \
		echo "error: the package contains unexpected files (listed above)" >&2; status=1; \
	fi; \
	exit "$$status"
	$(CARGO) publish --locked --all-features --dry-run

conform-readonly: ## Compare a live vMix with the simulator, read-only (VMIX_HOST)
	@test -n "$(VMIX_HOST)" || { echo "Set VMIX_HOST to the vMix to use" >&2; exit 1; }
	VMIX_HOST="$(VMIX_HOST)" VMIX_PORT="$(VMIX_PORT)" $(CARGO) test --locked --no-default-features --features sim --test sim_conformance live_readonly_conformance -- --ignored --exact --nocapture

conform-contracts: ## Replay a saved contract capture offline (VMIX_CAPTURE_INPUT)
	@test -n "$(VMIX_CAPTURE_INPUT)" -a -d "$(VMIX_CAPTURE_INPUT)" || { echo "Set VMIX_CAPTURE_INPUT to an existing capture directory" >&2; exit 1; }
	VMIX_CAPTURE_INPUT="$(VMIX_CAPTURE_INPUT)" $(CARGO) test --locked --no-default-features --features sim --test sim_conformance contract_capture::replay_saved_contract_capture -- --ignored --exact --nocapture
