CARGO ?= cargo
PYTHON ?= python3
YAMLLINT ?= yamllint
ACTIONLINT ?= actionlint
GIT ?= git
UV ?= uv
BUILD_JOBS ?= --jobs 6
NEXTEST_PROFILE ?= default

.DEFAULT_GOAL := check
# `make fmt` and `make check-fmt` call mdtablefix directly. `--git` selects the
# Markdown files Git tracks and `--include-untracked` adds the untracked files
# Git does not ignore, so a new document is formatted before it is staged.
# Both modes need mdtablefix 0.6.0 or later; CI pins the version at the
# install-mdtablefix step.
MDTABLEFIX ?= mdtablefix
MDTABLEFIX_SELECT = --git --include-untracked
MDTABLEFIX_RULES = --wrap --renumber --breaks --ellipsis --fences
# Vendored third-party trees keep upstream prose. `typos.toml` and
# `.markdownlint-cli2.jsonc` already exclude `patches/**`, and the vendored Rust
# sources carry their own `rustfmt.toml`. mdtablefix has no exclude flag, so the
# selection is filtered here.
#
# The filter is a shell pipeline, not `$(filter-out ...)` over `$(shell ...)`:
# make collapses that output to spaces and then splits paths on whitespace, so a
# document named `review notes.md` would reach mdtablefix as two arguments. The
# pipeline keeps one path per line and hands each over NUL-separated.
MDTABLEFIX_EXCLUDE = patches/
define mdtables
	$(MDTABLEFIX) $(MDTABLEFIX_SELECT) --list-files \
		| grep -v '^$(MDTABLEFIX_EXCLUDE)' \
		| while IFS= read -r file; do printf '%s\0' "$$file"; done \
		| xargs -0 -r $(MDTABLEFIX) $(1) $(MDTABLEFIX_RULES)
endef
MDLINT ?= $(shell command -v markdownlint-cli2 2>/dev/null || printf '%s' "$$HOME/.bun/bin/markdownlint-cli2")

.NOTPARALLEL:

.PHONY: check check-fmt fmt spelling test-github-actions-validation \
	interrogate lint lint-clippy lint-docs lint-policies lint-shell github-actions-lint \
	advisory build typecheck test test-harness check-ast-grep

# Run the complete local release/PR gate in the same sequential order as the
# existing scripts/check.sh checks.
check: check-fmt lint build test test-harness check-ast-grep advisory

check-fmt:
	$(CARGO) fmt --all -- --check
	$(call mdtables,--check)

# Apply the formatters check-fmt verifies.
fmt:
	$(CARGO) fmt --all
	$(call mdtables,--in-place)
	$(MDLINT) --fix "**/*.md"

# The gate regenerates typos.toml from the shared en-GB-oxendict dictionary and
# typos.local.toml, then checks every tracked file and the shared phrase
# corrections. The builder interpreter is pinned: it requires Python 3.14.
TYPOS_CONFIG_BUILDER_VERSION ?= v0.1.4
TYPOS_CONFIG_BUILDER = $(UV) tool run --python 3.14 --from \
  "git+https://github.com/leynos/typos-config-builder.git@$(TYPOS_CONFIG_BUILDER_VERSION)" \
  typos-config-builder

spelling:
	$(TYPOS_CONFIG_BUILDER) gate --repository . --scope all

test-github-actions-validation:
	PYTHONPATH=scripts $(UV) run --no-project --with 'PyYAML==6.0.3' $(PYTHON) -m unittest \
		discover -s scripts/tests -p 'test_github_actions_validation*.py'

# Interrogate measures docstring presence in the Python files under
# INTERROGATE_TARGETS; add a new Python directory there. Test fixtures are the
# only exclusion: they are data for tests, not code this repository maintains.
# No `--python` pin: a managed interpreter would be downloaded.
INTERROGATE_VERSION ?= 1.7.0
INTERROGATE_TARGETS ?= crates patches scripts tests
INTERROGATE = $(UV) tool run --from 'interrogate==$(INTERROGATE_VERSION)' interrogate --fail-under 100 --exclude '*/fixtures'

# To list each undocumented definition, run
# `make interrogate INTERROGATE_TARGETS="-vv crates patches scripts tests"`.
interrogate:
	$(INTERROGATE) $(INTERROGATE_TARGETS)

# Make adds this prerequisite to the `lint` rule below, which stays as it was.
lint: interrogate

lint: lint-shell lint-policies spelling github-actions-lint lint-clippy lint-docs

github-actions-lint:
	$(YAMLLINT) --config-file .yamllint.yml .github/workflows
	$(ACTIONLINT)

lint-shell:
	for script in scripts/*.sh scripts/**/*.sh; do \
		[ -f "$$script" ] || continue; \
		bash -n "$$script" || exit $$?; \
		if grep -Eq '^[[:space:]]*nfo([[:space:]]|$$)' "$$script"; then \
			echo "Found truncated 'nfo' command in $$script (should be print_info):" >&2; \
			grep -En '^[[:space:]]*nfo([[:space:]]|$$)' "$$script" >&2; \
			exit 1; \
		fi; \
	done

lint-policies:
	./scripts/check_workflow_security.sh
	./scripts/check-workflow-scripts.sh
	python3 scripts/check_compiler_cache_wiring.py
	./scripts/lint_structured_logging.sh

# Keep the existing warn-mode reports available without making them part of
# the hard lint baseline.
advisory:
	python3 scripts/check_rust_file_length.py --mode warn --max-lines 500
	python3 scripts/check_no_unwrap_expect_prod.py --mode warn --allowlist scripts/zen_allowlist.txt
	python3 scripts/check_zen_allowlist.py --mode warn --allowlist scripts/zen_allowlist.txt
	python3 scripts/check_agent_legibility.py --mode warn

lint-clippy:
	$(CARGO) clippy --locked --workspace --all-targets --all-features $(BUILD_JOBS) -- -D warnings

# Keep the existing documentation-generation gate. The docsrs warning policy
# joins this target with the later lint-configuration layer.
lint-docs:
	$(CARGO) doc --locked --workspace --no-deps $(BUILD_JOBS)

build:
	$(CARGO) build --locked --workspace $(BUILD_JOBS)

typecheck:
	$(CARGO) check --locked --workspace --all-targets --all-features $(BUILD_JOBS)

test:
	$(CARGO) nextest run --locked --workspace --all-features --no-fail-fast --profile $(NEXTEST_PROFILE) $(BUILD_JOBS)

# These focused suites are a separate full-gate step in scripts/check.sh.
test-harness:
	$(CARGO) nextest run --locked -p diapason-core -E 'binary(/pty_tests/)' $(BUILD_JOBS)
	$(CARGO) nextest run --locked -p diapason-bash-runner -E 'binary(/pipe_tests/)' $(BUILD_JOBS)
	$(CARGO) nextest run --locked -p diapason -E 'test(/inline_events/)' $(BUILD_JOBS)

# The legacy full gate treats ast-grep as optional when it is not installed.
check-ast-grep:
	if command -v ast-grep >/dev/null 2>&1; then \
		$(CARGO) run --locked --bin diapason -- check ast-grep; \
	else \
		echo "ast-grep is not installed; skipping optional repository scan."; \
	fi
