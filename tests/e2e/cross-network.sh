#!/usr/bin/env bash
# Cross-network end-to-end test (iroh sprint, TI.5).
#
# The control machine and a node sit on two Docker networks with no route
# between them. The node gets what a node setup file carries (the control
# key, the relay setting, a direct address hint that cannot work from its
# network, an enrolment token) and must enrol, come online and run a command
# through n0's public relays.
#
# Needs Docker and internet access, and Linux builds of `spawn` and
# `spawn-agent` in target/linux-out (or $SPAWN_LINUX_BIN), e.g.:
#   docker run --rm -v "$PWD:/src" -w /src -e CARGO_TARGET_DIR=/src/target/linux \
#     rust:1.100.0 cargo build -p spawn-agent -p spawn-orchestrator --release --locked
#   mkdir -p target/linux-out && cp target/linux/release/{spawn,spawn-agent} target/linux-out/
set -euo pipefail
export MSYS_NO_PATHCONV=1

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN=${SPAWN_LINUX_BIN:-$ROOT/target/linux-out}
IMAGE=${SPAWN_E2E_IMAGE:-rust:1.100.0}
P=spawn-xnet
PY=
for candidate in python3 python; do
    if "$candidate" -c 'import json' >/dev/null 2>&1; then PY=$candidate; break; fi
done
# Docker Desktop on Windows wants D:/... rather than /d/...
BIN_HOST=$(cd "$BIN" && (pwd -W 2>/dev/null || pwd))

step() { printf '\n== %s\n' "$*"; }
fail() {
    printf '\nFAIL: %s\n' "$*" >&2
    echo "--- control log" >&2; docker logs "$P-ctl" 2>&1 | tail -30 >&2 || true
    echo "--- node log" >&2; docker logs "$P-node" 2>&1 | tail -30 >&2 || true
    exit 1
}
field() { "$PY" -c 'import json,sys
v=json.load(sys.stdin)
for k in sys.argv[1].split("."):
    v=v[int(k)] if isinstance(v,list) else v.get(k)
print("" if v is None else v)' "$1"; }
cleanup() {
    docker rm -f "$P-ctl" "$P-node" >/dev/null 2>&1 || true
    docker network rm "$P-a" "$P-b" >/dev/null 2>&1 || true
}
trap cleanup EXIT
cleanup

[ -f "$BIN/spawn" ] && [ -f "$BIN/spawn-agent" ] || fail "no Linux binaries in $BIN"
[ -n "$PY" ] || fail "needs Python 3 to read JSON"

step "two networks with no route between them"
docker network create "$P-a" >/dev/null
docker network create "$P-b" >/dev/null

step "control machine on network A (public relays)"
docker run -d --name "$P-ctl" --network "$P-a" -v "$BIN_HOST:/opt/spawn:ro" "$IMAGE" \
    /opt/spawn/spawn serve --data-dir /data --listen 0.0.0.0:8443 --relay default >/dev/null
for _ in $(seq 60); do
    docker exec "$P-ctl" test -s /data/orchestrator.fingerprint && break
    sleep 1
done
FP=$(docker exec "$P-ctl" cat /data/orchestrator.fingerprint | tr -d '\r\n')
[ -n "$FP" ] || fail "control service did not start"
CTL_IP=$(docker inspect -f "{{(index .NetworkSettings.Networks \"$P-a\").IPAddress}}" "$P-ctl")
echo "control $FP at $CTL_IP (network A)"

ADMIN=$(docker exec "$P-ctl" /opt/spawn/spawn admin --data-dir /data --json create-token \
    --user e2e --role admin --scope node:read --scope node:enroll --scope node:approve \
    --scope node:exec | field token)
cli() {
    docker exec -e SPAWN_URL=https://127.0.0.1:8443 -e SPAWN_FINGERPRINT="$FP" \
        -e SPAWN_TOKEN="$ADMIN" "$P-ctl" /opt/spawn/spawn "$@"
}
for _ in $(seq 30); do cli whoami >/dev/null 2>&1 && break; sleep 1; done
cli whoami >/dev/null || fail "API never answered"

step "a node setup's join information"
CREATED=$(cli --json enroll-token --name "XNET NODE" --device-type server --purpose dev)
KEY=$(field join.key <<<"$CREATED")
RELAY=$(field join.relay <<<"$CREATED")
HINT=$(field join.addresses.0 <<<"$CREATED")
ENROLL=$(field token <<<"$CREATED")
echo "key $KEY, relay '${RELAY:-default}', direct hint $HINT"
[ ${#KEY} -eq 64 ] || fail "no control key in the join information"

step "node on network B cannot reach network A directly"
docker run -d --name "$P-node" --network "$P-b" -v "$BIN_HOST:/opt/spawn:ro" \
    -e SPAWN_ENROLL_TOKEN="$ENROLL" "$IMAGE" \
    /opt/spawn/spawn-agent --orchestrator-key "$KEY" --orchestrator "$HINT" \
    --relay "${RELAY:-default}" --key-file /node/node.key >/dev/null
if docker exec "$P-node" timeout 5 bash -c "</dev/tcp/$CTL_IP/8443" 2>/dev/null; then
    fail "network B reaches $CTL_IP:8443; the networks are not isolated"
fi
echo "no route from B to $CTL_IP: ok"

step "the node enrols and comes online through the relays"
ALIAS=
for _ in $(seq 90); do
    ALIAS=$(cli --json ls --online | field nodes.0.alias 2>/dev/null || true)
    [ -n "$ALIAS" ] && break
    sleep 1
done
[ -n "$ALIAS" ] || fail "the node never came online"
echo "online as $ALIAS"

step "run a command on the node from the control machine"
OUT=$(cli exec "$ALIAS" 'echo "hello from $(hostname) on network B"')
echo "$OUT"
grep -q "hello from" <<<"$OUT" || fail "unexpected exec output"

step "connection route"
docker logs "$P-node" 2>&1 | grep -iE 'route' | tail -3 || true

printf '\nPASS: control and node on separate networks, connected by key through the relays\n'
