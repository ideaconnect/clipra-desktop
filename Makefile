# Clipra Desktop: the everyday developer tasks. `make` (or `make help`) lists them.
# Releases and the longer tasks (FFmpeg, ONNX Runtime, models, packages) are `cargo xtask`.

# Cargo comes from rustup, whose folder is not always on PATH.
export PATH := $(HOME)/.cargo/bin:$(PATH)

CARGO ?= cargo
# Files `make run` opens in a new project: make run ARGS="clip.mp4 photo.jpg"
ARGS ?=
# Clipra's log, unless RUST_LOG is set already.
RUST_LOG ?= info,zbus=warn,tracing=warn
export RUST_LOG

.DEFAULT_GOAL := help
.PHONY: help build debug run run-debug test fmt lint licenses deny check desktop clean distclean

help: ## List the tasks
	@awk 'BEGIN { FS = ":.*## " } /^[a-z-]+:.*## / { printf "  make %-10s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

build: ## Build the release binary (target/release/clipra)
	$(CARGO) build --release -p clipra

debug: ## Build the development binary (target/debug/clipra)
	$(CARGO) build -p clipra

run: build ## Build and start Clipra (release); ARGS="files" opens them in a new project
	./target/release/clipra $(ARGS)

run-debug: debug ## Build and start the development binary
	./target/debug/clipra $(ARGS)

test: ## Run every test in the workspace
	$(CARGO) test --workspace

fmt: ## Format the code
	$(CARGO) fmt --all

lint: ## Check the formatting and run clippy, as CI does
	$(CARGO) fmt --all --check
	$(CARGO) clippy --workspace --all-targets -- -D warnings

deny: ## Check licenses, advisories and sources (cargo deny)
	$(CARGO) deny check

licenses: ## Check the Open source licenses list against Cargo.lock, as CI does
	$(CARGO) xtask licenses --check

check: lint licenses test deny ## Everything a pull request needs, as CI runs it: lint, licenses, test, deny

desktop: build ## Put the release build in the application menu, with its icon
	$(CARGO) xtask desktop

clean: ## Delete the build outputs (target/); the dev cache in ~/.cache/clipra-dev stays
	$(CARGO) clean

distclean: clean ## Also delete the packages in dist/
	rm -rf dist
