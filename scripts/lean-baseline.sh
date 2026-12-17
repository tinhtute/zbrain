#!/usr/bin/env bash
# scripts/lean-baseline.sh — deterministic lean metrics for the repo, as JSON
# with sorted keys on stdout. Committed snapshot: docs/proofs/lean-baseline.json.
#
# Usage: scripts/lean-baseline.sh   (any cwd; the repo root comes from this path)
set -euo pipefail
export LC_ALL=C

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

# owner_steps_doc_to_approved: zbrain invocations in scripts/smoke.sh from the
# "evidence add" line through the approval line (the owner ceremony driver).
owner_steps="$(awk '
  /zbrain evidence add/ { on = 1 }
  on && /^[[:space:]]*#/ { next }
  on && (/(^|[^[:alnum:]_])zbrain[[:space:]]/ || /owner_approve/) { n++ }
  on && /owner_approve/ { on = 0 }
  END { print n + 0 }
' scripts/smoke.sh)"

# cli_command_count: distinct first words under "Commands:" in --help.
cli_commands="$(cargo run -q -p zbrain -- --help 2>/dev/null |
  awk '/^Commands:/ { on = 1; next } on && /^$/ { exit } on { print $1 }' |
  sort -u | wc -l | tr -d ' ')"

# production_loc: per file, lines before the first #[cfg(test)] (whole file if none).
loc="$(find crates/zbrain/src -name '*.rs' -type f | sort | xargs awk '
  FNR == 1 { stop = 0 }
  !stop && /^[[:space:]]*#\[cfg\(test\)\]/ { stop = 1 }
  !stop { n++ }
  END { print n + 0 }
')"

# docs_drift_count: stale-stack literals plus MCP revisions not in the supported list.
literal="$( (rg -o 'Go-native|go build|embed\.go' CLAUDE.md docs/proofs/surface.txt assets/ || true) | wc -l | tr -d ' ')"
supported="$(awk '/SUPPORTED_PROTOCOL_VERSIONS/ { on = 1 } on { print } on && /\];/ { exit }' \
  crates/zbrain/src/mcp/protocol.rs | rg -o '[0-9]{4}-[0-9]{2}-[0-9]{2}' | sort -u)"
revisions="$( (rg --no-filename -i 'protocol|revision' README.md AGENTS.md || true) | (rg -o '[0-9]{4}-[0-9]{2}-[0-9]{2}' || true) | sort)"
stale=0
while IFS= read -r rev; do
  [ -z "$rev" ] && continue
  printf '%s\n' "$supported" | grep -qx -- "$rev" || stale=$((stale + 1))
done <<< "$revisions"
drift=$((literal + stale))

jq -n -S \
  --argjson cli "$cli_commands" --argjson drift "$drift" \
  --argjson loc "$loc" --argjson steps "$owner_steps" \
  '{cli_command_count: $cli, docs_drift_count: $drift, owner_steps_doc_to_approved: $steps, production_loc: $loc}'
