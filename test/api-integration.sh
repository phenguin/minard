#!/usr/bin/env bash
# =============================================================================
# Minard API Integration Tests
#
# The test owns its whole environment. It never talks to a server it did not
# start, so it cannot write fixture annotations into a real database:
#
#   1. create a temporary directory with a throwaway DuckDB file;
#   2. load this repository into it with the loader (a self-scan, ~3 s);
#   3. start the server from this checkout on a free port (never 3000);
#   4. run the assertions against that server;
#   5. on exit, stop the server and delete the directory (trap).
#
# Requires: curl, python3, node, a built server (spago build -p minard-server)
# and a built loader (cd minard-loader && cargo build --release). The self-scan
# reads this checkout's compiled output/, so build the PureScript packages
# first.
#
# Usage:
#   ./test/api-integration.sh      # or: make test-api
#
# Environment:
#   MINARD_LOADER     loader binary (default: minard-loader/target/release/minard-loader)
#   MINARD_TEST_PORT  port for the test server (default: a free port; 3000 is refused)
# =============================================================================

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOADER="${MINARD_LOADER:-$ROOT/minard-loader/target/release/minard-loader}"
PASS=0
FAIL=0

die() { printf "\033[31m%s\033[0m\n" "$1" >&2; exit 1; }

# — Test environment —

free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'
}

[[ -x "$LOADER" ]] || die "Loader not found at $LOADER (cd minard-loader && cargo build --release)"
[[ -f "$ROOT/output/Server.Main/index.js" ]] || die "Server not built (spago build -p minard-server)"

PORT="${MINARD_TEST_PORT:-$(free_port)}"
[[ "$PORT" != "3000" ]] || die "Refusing port 3000: it is the default port of a real Minard instance"
BASE="http://127.0.0.1:$PORT"
port_is_free() {
  python3 -c 'import socket, sys; s = socket.socket(); s.bind(("0.0.0.0", int(sys.argv[1])))' "$1" 2>/dev/null
}
port_is_free "$PORT" \
  || die "Port $PORT is in use; refusing to test against a server this script did not start"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/minard-api-test.XXXXXX")"
DB="$WORK_DIR/test.duckdb"
SERVER_PID=""

cleanup() {
  if [[ -n "$SERVER_PID" ]]; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

printf "\n\033[1mMinard API Integration Tests\033[0m\n"
printf "Database: %s (throwaway)\n" "$DB"
printf "Loading this repository into it...\n"
"$LOADER" load --scan "$ROOT" -d "$DB" -q > "$WORK_DIR/loader.log" 2>&1 \
  || { cat "$WORK_DIR/loader.log" >&2; die "Loader failed"; }

(cd "$ROOT" && exec env MINARD_DB="$DB" PORT="$PORT" node server/run.js) \
  > "$WORK_DIR/server.log" 2>&1 &
SERVER_PID=$!

for _ in $(seq 1 60); do
  kill -0 "$SERVER_PID" 2>/dev/null || { cat "$WORK_DIR/server.log" >&2; die "Test server exited during startup"; }
  curl -sf --max-time 1 "$BASE/health" >/dev/null 2>&1 && break
  sleep 0.5
done
printf "Target: %s (test server, pid %s)\n\n" "$BASE" "$SERVER_PID"

# — Helpers —

pass() { PASS=$((PASS + 1)); printf "  \033[32m✓\033[0m %s\n" "$1"; }
fail() { FAIL=$((FAIL + 1)); printf "  \033[31m✗\033[0m %s\n" "$1"; }

assert_eq() {
  local actual="$1" expected="$2" label="$3"
  if [[ "$actual" == "$expected" ]]; then
    pass "$label"
  else
    fail "$label (expected '$expected', got '$actual')"
  fi
}

assert_contains() {
  local haystack="$1" needle="$2" label="$3"
  if echo "$haystack" | grep -qF "$needle"; then
    pass "$label"
  else
    fail "$label (expected to contain '$needle')"
  fi
}

assert_not_empty() {
  local val="$1" label="$2"
  if [[ -n "$val" ]]; then
    pass "$label"
  else
    fail "$label (was empty)"
  fi
}

json_field() {
  python3 -c "import sys,json; d=json.load(sys.stdin); print(d$1)"
}

# — Preflight —

HEALTH=$(curl -sf "$BASE/health" 2>/dev/null || echo "FAIL")
if [[ "$HEALTH" != "OK" ]]; then
  cat "$WORK_DIR/server.log" >&2
  die "Test server did not become healthy at $BASE"
fi
pass "Server is healthy"

# =============================================================================
# 1. Core endpoints
# =============================================================================

printf "\n\033[1m— Core Endpoints —\033[0m\n"

STATS=$(curl -sf "$BASE/api/v2/stats")
MODULES=$(echo "$STATS" | json_field "['modules']")
assert_not_empty "$MODULES" "GET /api/v2/stats returns module count"

PKG_COUNT=$(curl -sf "$BASE/api/v2/packages" | json_field "['count']")
assert_not_empty "$PKG_COUNT" "GET /api/v2/packages returns count"

read -r LATEST_PKG_COUNT PROJECT_ID < <(curl -sf "$BASE/api/v2/snapshots" | python3 -c '
import json, sys
snapshots = json.load(sys.stdin).get("snapshots", [])
print(snapshots[0]["packageCount"], snapshots[0]["projectId"]) if snapshots else print("", "")
')
assert_eq "$PKG_COUNT" "$LATEST_PKG_COUNT" \
  "Unscoped package listing uses the newest loaded snapshot"
assert_not_empty "$PROJECT_ID" "Newest loaded snapshot belongs to a project"

MOD_COUNT=$(curl -sf "$BASE/api/v2/modules" | json_field "['count']")
assert_not_empty "$MOD_COUNT" "GET /api/v2/modules returns count"

MODULES_LIST=$(curl -sf "$BASE/api/v2/modules")
read -r FIRST_MOD_ID FIRST_MOD_NAME < <(echo "$MODULES_LIST" | python3 -c "
import sys,json; d=json.load(sys.stdin)
mods = [m for m in d['modules'] if m.get('declarationCount', 0) > 0]
print(mods[0]['id'], mods[0]['name']) if mods else print('', '')
")
assert_not_empty "$FIRST_MOD_ID" "Loaded snapshot has a module with declarations"

# =============================================================================
# 2. Annotations CRUD
# =============================================================================

printf "\n\033[1m— Annotations CRUD —\033[0m\n"

# Create a root annotation
ROOT=$(curl -sf -X POST "$BASE/api/v2/annotations" \
  -H 'Content-Type: application/json' \
  -d "{
    \"project_id\": $PROJECT_ID,
    \"target_type\": \"module\",
    \"target_id\": \"$FIRST_MOD_NAME\",
    \"kind\": \"summary\",
    \"value\": \"Test root annotation for integration tests.\",
    \"source\": \"ai\",
    \"confidence\": 0.85
  }")
ROOT_ID=$(echo "$ROOT" | json_field "['id']")
ROOT_SUPERSEDES=$(echo "$ROOT" | json_field "['supersedes']")

assert_not_empty "$ROOT_ID" "POST /annotations creates annotation (id=$ROOT_ID)"
assert_eq "$ROOT_SUPERSEDES" "None" "Root annotation has supersedes=null"

ROOT_STATUS=$(echo "$ROOT" | json_field "['status']")
assert_eq "$ROOT_STATUS" "proposed" "New annotation defaults to proposed"

ROOT_SOURCE=$(echo "$ROOT" | json_field "['source']")
assert_eq "$ROOT_SOURCE" "ai" "Source field preserved"

# GET the annotation back
GOT=$(curl -sf "$BASE/api/v2/annotations/$ROOT_ID")
GOT_ID=$(echo "$GOT" | json_field "['id']")
assert_eq "$GOT_ID" "$ROOT_ID" "GET /annotations/:id returns correct annotation"

GOT_VALUE=$(echo "$GOT" | json_field "['value']")
assert_contains "$GOT_VALUE" "Test root annotation" "GET returns correct value"

# List with filter
LIST=$(curl -sf "$BASE/api/v2/annotations?target_type=module&target_id=$FIRST_MOD_NAME")
LIST_COUNT=$(echo "$LIST" | json_field "['count']")
assert_eq "$LIST_COUNT" "1" "GET /annotations?target_id filter returns the one new annotation"

# PATCH status
PATCHED=$(curl -sf -X PATCH "$BASE/api/v2/annotations/$ROOT_ID" \
  -H 'Content-Type: application/json' \
  -d '{"status": "confirmed"}')
PATCHED_STATUS=$(echo "$PATCHED" | json_field "['status']")
assert_eq "$PATCHED_STATUS" "confirmed" "PATCH /annotations/:id updates status"

# PATCH value
PATCHED2=$(curl -sf -X PATCH "$BASE/api/v2/annotations/$ROOT_ID" \
  -H 'Content-Type: application/json' \
  -d '{"value": "Updated test value."}')
PATCHED2_VALUE=$(echo "$PATCHED2" | json_field "['value']")
assert_contains "$PATCHED2_VALUE" "Updated test value" "PATCH /annotations/:id updates value"

# =============================================================================
# 3. Supersedes / Thread Chains
# =============================================================================

printf "\n\033[1m— Supersedes / Thread Chains —\033[0m\n"

# Create a reply (supersedes the root)
REPLY1=$(curl -sf -X POST "$BASE/api/v2/annotations" \
  -H 'Content-Type: application/json' \
  -d "{
    \"project_id\": $PROJECT_ID,
    \"target_type\": \"module\",
    \"target_id\": \"$FIRST_MOD_NAME\",
    \"kind\": \"summary\",
    \"value\": \"Human reply: I disagree with the test annotation.\",
    \"source\": \"human\",
    \"supersedes\": $ROOT_ID
  }")
REPLY1_ID=$(echo "$REPLY1" | json_field "['id']")
REPLY1_SUPER=$(echo "$REPLY1" | json_field "['supersedes']")

assert_not_empty "$REPLY1_ID" "POST reply with supersedes creates annotation (id=$REPLY1_ID)"
assert_eq "$REPLY1_SUPER" "$ROOT_ID" "Reply supersedes points to root ($ROOT_ID)"

# Create a counter-reply (supersedes the reply)
REPLY2=$(curl -sf -X POST "$BASE/api/v2/annotations" \
  -H 'Content-Type: application/json' \
  -d "{
    \"project_id\": $PROJECT_ID,
    \"target_type\": \"module\",
    \"target_id\": \"$FIRST_MOD_NAME\",
    \"kind\": \"summary\",
    \"value\": \"AI counter-reply: revised summary incorporating feedback.\",
    \"source\": \"ai\",
    \"confidence\": 0.9,
    \"supersedes\": $REPLY1_ID
  }")
REPLY2_ID=$(echo "$REPLY2" | json_field "['id']")
REPLY2_SUPER=$(echo "$REPLY2" | json_field "['supersedes']")

assert_not_empty "$REPLY2_ID" "POST counter-reply creates annotation (id=$REPLY2_ID)"
assert_eq "$REPLY2_SUPER" "$REPLY1_ID" "Counter-reply supersedes the reply ($REPLY1_ID)"

# Verify the full chain via list endpoint
CHAIN=$(curl -sf "$BASE/api/v2/annotations?target_type=module&target_id=$FIRST_MOD_NAME")
CHAIN_COUNT=$(echo "$CHAIN" | json_field "['count']")
assert_eq "$CHAIN_COUNT" "3" "Thread has exactly the 3 new annotations"

# Verify chain integrity: each annotation's supersedes is correct
CHAIN_OK=$(echo "$CHAIN" | python3 -c "
import sys, json
data = json.load(sys.stdin)
by_id = {a['id']: a for a in data['annotations']}
root = by_id.get($ROOT_ID)
r1 = by_id.get($REPLY1_ID)
r2 = by_id.get($REPLY2_ID)
ok = (root and root['supersedes'] is None
      and r1 and r1['supersedes'] == $ROOT_ID
      and r2 and r2['supersedes'] == $REPLY1_ID)
print('OK' if ok else 'FAIL')
")
assert_eq "$CHAIN_OK" "OK" "Thread chain integrity: root -> reply -> counter-reply"

# =============================================================================
# 4. Report Generation
# =============================================================================

printf "\n\033[1m— Report Generation —\033[0m\n"

REPORT=$(curl -sf "$BASE/api/v2/report")
assert_not_empty "$REPORT" "GET /api/v2/report returns content"
assert_contains "$REPORT" "# Codebase Report" "Report has markdown header"
assert_contains "$REPORT" "**Total annotations:**" "Report has summary stats"

# Check threaded display in report (our test thread should appear)
assert_contains "$REPORT" "Updated test value" "Report contains root annotation"
assert_contains "$REPORT" "> Human reply" "Report shows reply as blockquote"
assert_contains "$REPORT" "(human)" "Report includes source tag on reply"
assert_contains "$REPORT" "> AI counter-reply" "Report shows counter-reply as blockquote"
assert_contains "$REPORT" "(ai)" "Report includes source tag on counter-reply"

# =============================================================================
# 5. Validation / Error Handling
# =============================================================================

printf "\n\033[1m— Validation / Error Handling —\033[0m\n"

# Missing required fields
BAD_CREATE=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$BASE/api/v2/annotations" \
  -H 'Content-Type: application/json' \
  -d '{"target_type": "module"}')
assert_eq "$BAD_CREATE" "400" "POST with missing fields returns 400"

# Invalid JSON body
BAD_JSON=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$BASE/api/v2/annotations" \
  -H 'Content-Type: application/json' \
  -d 'not json at all')
assert_eq "$BAD_JSON" "400" "POST with invalid JSON returns 400"

# PATCH with nothing to update
BAD_PATCH=$(curl -s -o /dev/null -w "%{http_code}" -X PATCH "$BASE/api/v2/annotations/$ROOT_ID" \
  -H 'Content-Type: application/json' \
  -d '{}')
assert_eq "$BAD_PATCH" "400" "PATCH with no updateable fields returns 400"

# GET nonexistent annotation
NOT_FOUND=$(curl -s -o /dev/null -w "%{http_code}" "$BASE/api/v2/annotations/999999")
assert_eq "$NOT_FOUND" "404" "GET nonexistent annotation returns 404"

# =============================================================================
# 6. Module & Declaration Endpoints
# =============================================================================

printf "\n\033[1m— Module & Declaration Endpoints —\033[0m\n"

# Use the loaded module selected during preflight. The default snapshot may be
# Minard itself or another project loaded after it.
if [[ -n "$FIRST_MOD_ID" ]]; then
  DECLS=$(curl -sf "$BASE/api/v2/module-declarations/$FIRST_MOD_ID")
  DECL_COUNT=$(echo "$DECLS" | json_field "['count']")
  assert_not_empty "$DECL_COUNT" "GET /module-declarations/:id returns declarations (count=$DECL_COUNT)"
else
  fail "No loaded module with declarations found"
fi

# Search
SEARCH=$(curl -sf "$BASE/api/v2/search/$FIRST_MOD_NAME")
SEARCH_COUNT=$(echo "$SEARCH" | json_field "['count']")
[[ "$SEARCH_COUNT" -ge 1 ]] && pass "GET /search/:query returns results (count=$SEARCH_COUNT)" \
                              || fail "GET /search/:query returns results (count=$SEARCH_COUNT)"

# All imports (bulk)
IMPORTS=$(curl -sf "$BASE/api/v2/all-imports")
IMPORT_COUNT=$(echo "$IMPORTS" | json_field "['count']")
assert_not_empty "$IMPORT_COUNT" "GET /all-imports returns bulk data (count=$IMPORT_COUNT)"

# =============================================================================
# 7. Code Scope
# =============================================================================

printf "\n\033[1m— Code Scope —\033[0m\n"

# The self-scan is PureScript, whose modules have no component kind (NULL),
# and unknown kinds count as production: the scope must keep every module.
PROD_MOD_COUNT=$(curl -sf "$BASE/api/v2/modules?scope=production" | json_field "['count']")
assert_eq "$PROD_MOD_COUNT" "$MOD_COUNT" "scope=production keeps modules of unknown component kind"

ALL_MOD_COUNT=$(curl -sf "$BASE/api/v2/modules?scope=all" | json_field "['count']")
assert_eq "$ALL_MOD_COUNT" "$MOD_COUNT" "scope=all equals the unscoped listing"

HAS_KIND=$(curl -sf "$BASE/api/v2/modules/$FIRST_MOD_ID" | python3 -c "import sys,json; print('componentKind' in json.load(sys.stdin))")
assert_eq "$HAS_KIND" "True" "GET /modules/:id exposes componentKind"

BAD_SCOPE=$(curl -s -o /dev/null -w "%{http_code}" "$BASE/api/v2/modules?scope=tests")
assert_eq "$BAD_SCOPE" "400" "Unknown scope value returns 400"

# =============================================================================
# Summary
# =============================================================================

TOTAL=$((PASS + FAIL))
printf "\n\033[1m— Results —\033[0m\n"
printf "  %d/%d passed" "$PASS" "$TOTAL"
if [[ $FAIL -gt 0 ]]; then
  printf " (\033[31m%d failed\033[0m)" "$FAIL"
fi
printf "\n\n"

[[ $FAIL -eq 0 ]] && exit 0 || exit 1
