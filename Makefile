# Shortcuts for the commands in CLAUDE.md and CI. CI's `check` job runs `make check` on each platform;
# `make` lists the targets: it prints each target's `## ` comment.
# foundation's Makefile has the same shape and shared targets; keep the two alike.
.DEFAULT_GOAL := help
.PHONY: help check fmt lint deps test test-scripts test-rolls test-windows test-simulation doc clean release-prep release release-dry-run build musl

help: ## Show the available targets and how to use them
	@echo 'Usage: make [target] [VERSION=x.y.z]'
	@echo
	@awk 'BEGIN {FS = ":.*## "} /^[a-zA-Z_-]+:.*## / {printf "  %-16s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

check: test-scripts deps lint test test-rolls test-windows test-simulation ## Run everything CI's check job runs; run it before you push

fmt: ## Format all crates in place
	cargo fmt --all

lint: ## Check formatting and run clippy with warnings as errors
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings

# The names of a package and its runtime dependencies, on every platform and with every feature.
crates = cargo tree -p $(1) -e normal --all-features --target all --prefix none | cut -d' ' -f1 | sort -u | xargs

deps: ## Check that the runtime dependencies are the ones ADR 0012 and ADR 0058 allow
	test "$$($(call crates,segment-log-core))" = "segment-log-core"
	test "$$($(call crates,segment-log-server))" = "libc segment-log-core segment-log-server"

test: ## Run the workspace tests
	cargo test --workspace

test-scripts: ## Run the tests of the scripts: syscall verifiers, evidence summaries, release prep
	python3 -m unittest discover -s scripts -p 'test_*.py'

# 65 bytes rolls after each group, 256 after a few.
test-rolls: ## Rerun every scenario across rolls
	SEGMENT_LOG_TEST_ROLL_BYTES=65 cargo test --workspace
	SEGMENT_LOG_TEST_ROLL_BYTES=256 cargo test --workspace

# 64 bytes is under most frames, 256 holds a few. Each finds bugs that the other misses (issue 239).
test-windows: ## Rerun the core's own tests across read windows
	SEGMENT_LOG_TEST_READ_WINDOW=64 SEGMENT_LOG_TEST_ROLL_BYTES=256 cargo test -p segment-log-core --lib
	SEGMENT_LOG_TEST_READ_WINDOW=256 cargo test -p segment-log-core --lib

# Every feature, so that one which breaks the log fails here (issue 231).
test-simulation: ## Lint and test with every feature: the public simulation API and its seeded crash test (ADR 0072)
	cargo clippy --workspace --all-targets --all-features -- -D warnings
	cargo test --workspace --all-features

doc: ## Build the API docs and open them
	cargo doc --workspace --no-deps --open

clean: ## Remove build output
	cargo clean

release-prep: ## Edit every version string and date the CHANGELOG, for a pull request: make release-prep VERSION=0.1.0
	scripts/release-prep.py $(VERSION)

release: ## Cut a release once its prep is on main: make release VERSION=0.1.0
	scripts/release.sh $(VERSION)

release-dry-run: ## Rehearse a release without publishing: make release-dry-run VERSION=0.1.0
	scripts/release.sh $(VERSION) --dry-run

build: ## Build release binaries
	cargo build --release

musl: ## Build the guest server binary for Linux x86_64 (musl)
	rustup target add x86_64-unknown-linux-musl
	cargo build --release -p segment-log-server --target x86_64-unknown-linux-musl
