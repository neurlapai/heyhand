#!/usr/bin/env bash
# Exercise the real workflow steps with a stubbed GitHub API, never a token.
set -euo pipefail
cd "$(dirname "$0")/.."
step() {
  ruby -ryaml -e 'puts YAML.load_file(ARGV[0]).fetch("jobs").fetch(ARGV[1]).fetch("steps").first.fetch("run")' ".github/workflows/$1.yml" "$2"
}
gate=$(step contributors check)
preflight=$(step test contributor)
export GITHUB_EVENT_NAME=workflow_run GITHUB_REPOSITORY=example/test GITHUB_RUN_ID=1
export GITHUB_SERVER_URL=https://example.test GITHUB_STEP_SUMMARY=/dev/null
export APPROVED='{"22178197":"owner","42":"renamed"}' PR_NUMBER=2
export OPENER_ID=42
bash -eo pipefail -c "$preflight"
if OPENER_ID=43 bash -eo pipefail -c "$preflight" >/dev/null; then exit 1; fi

gh() {
  case "$*" in
    'api --paginate '*) printf '%s\n' 1 2 3 4 ;;
    'api repos/example/test/pulls/'[1-4])
      case "$2" in
        */1) id=22178197 ;;
        */2) id=42 ;;
        */3) id=43 ;;
        */4) echo '{"state":"closed"}'; return ;;
      esac
      # All three open PRs share a SHA and a login label. Only IDs count.
      printf '{"state":"open","user":{"id":%s,"login":"owner"},"head":{"sha":"%040d"}}\n' "$id" 1 ;;
    'api repos/example/test/commits/'*) echo "${PREVIOUS:-}" ;;
    'api --method POST repos/example/test/statuses/'*'state=success -f context=Approved contributor '*) echo approved ;;
    'api --method PATCH repos/example/test/pulls/3 -f state=closed --silent') echo closed ;;
    *) echo "Unexpected API call: $*" >&2; exit 1 ;;
  esac
}
export -f gh
run_gate() { bash -eo pipefail -c "$gate"; }
[[ $(run_gate) == $'approved\napproved\nclosed' ]]
[[ $(PREVIOUS=success run_gate) == closed ]]
[[ $(GITHUB_EVENT_NAME=pull_request run_gate) == approved ]]
[[ -z $(GITHUB_EVENT_NAME=pull_request PR_NUMBER=3 run_gate) ]]
for policy in '' 'null' '{}' '[]' '{' '{"22178197":"owner","bad":"login"}' "$APPROVED {}"; do
  if output=$(APPROVED="$policy" run_gate 2>/dev/null); then exit 1; fi
  [[ "$output" == "::error::Missing or invalid HEYHAND_APPROVED_CONTRIBUTORS" ]]
done
echo 'Contributor gate tests passed.'
