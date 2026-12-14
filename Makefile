.PHONY: build release lint test test-e2e clean install verify-raft verify-elevator verify-examples help \
	change release-prepare release-check release-notes release-package release-publish

# Each directory under examples/ holding .p files is one P project.
EXAMPLES := $(patsubst %/,%,$(sort $(dir $(wildcard examples/*/*.p))))

all: lint test build ## Run lint, tests, and build

help: ## Show this message
	@echo "🛠️ Dev Commands\n"
	@grep -E '^[a-zA-Z_0-9-]+:.*?## .*$$' $(MAKEFILE_LIST) | sort | awk 'BEGIN {FS = ":.*?## "}; {printf "\033[36m%-30s\033[0m %s\n", $$1, $$2}'

build: ## Build debug binary
	cargo build

release: ## Build optimized release binary
	cargo build --release

lint: ## Check formatting, run clippy, lint P examples
	cargo fmt -- --check
	cargo clippy --all-targets -- -D warnings
	@for ex in $(EXAMPLES); do \
		cargo run -q -- format --check $$ex && cargo run -q -- lint $$ex || exit 1; \
	done

test: ## Run all test suites
	cargo test

test-e2e: ## Run regression tests only
	cargo test --test regression

clean: ## Remove build artifacts
	cargo clean

install: release ## Build release and install to ~/.cargo/bin
	cargo install --path .

verify-raft: ## Run model checker on the Raft example
	cargo run -q -- verify examples/raft -t TestRaft

verify-elevator: ## Run model checker on the Elevator example
	cargo run -q -- verify examples/elevator -t TestElevator

# Raft is left out because its model currently has a two-leaders counterexample.
verify-examples: ## Run model checker on every example except Raft
	@for ex in $(filter-out examples/raft,$(EXAMPLES)); do \
		cargo run -q -- verify $$ex || exit 1; \
	done

# --- Releases (RELEASE.md) ---

# The changelog is changie's: each change adds a file to .changes/unreleased, and each release
# batches them into its version's notes. Go runs the pinned changie: there is nothing to install.
CHANGIE := go run github.com/miniscruff/changie@v1.26.0

change: ## Record a change for the next release's notes
	$(CHANGIE) new

# A prerelease, as v1.2.3-rc.1, keeps the unreleased changes for its version, whose release then
# leaves the prereleases' notes out of the changelog.
release-prepare: ## Write VERSION's notes, CHANGELOG.md and Cargo's version (VERSION=v1.2.3)
	@test -n "$(VERSION)" || { echo "usage: make release-prepare VERSION=v1.2.3" >&2; exit 2; }
	$(CHANGIE) batch $(VERSION) $(if $(findstring -,$(VERSION)),--keep,--remove-prereleases)
	$(CHANGIE) merge

release-check: ## Check that the tag VERSION, the changelog and Cargo agree
	scripts/release.sh check "$(VERSION)"

release-notes: ## Print VERSION's GitHub release notes
	@scripts/release.sh notes "$(VERSION)"

release-package: ## Build VERSION's archive for TARGET, a Rust target, in target/dist
	scripts/release.sh package "$(VERSION)" "$(TARGET)"

release-publish: ## Publish VERSION's GitHub release with the archives in DIR
	scripts/release.sh publish "$(VERSION)" "$(DIR)"
