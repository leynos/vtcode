#!/usr/bin/env bash
# Check the external search tool and the real headless PTY backend.
set -euo pipefail

command -v rg >/dev/null
printf '%s\n' 'test content' | rg -Fxq 'test content'
exec cargo nextest run --locked -p diapason-core --test pty_tests
