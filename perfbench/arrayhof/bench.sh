#!/usr/bin/env bash
# The Python reference walks six 200k-element sweeps per pass, so one run is
# enough to compare checksums without dominating the wall clock.
PYTHON_RUNS=${PYTHON_RUNS:-1}
export PYTHON_RUNS
exec "$(dirname "${BASH_SOURCE[0]}")/../harness.sh" "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
