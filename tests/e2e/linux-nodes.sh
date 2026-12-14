#!/usr/bin/env bash
# Pretend Linux machines for testing Spawn on one computer.
#
# Each machine is an Ubuntu container that boots systemd, so the real Linux
# node setup file installs the spawn-agent service in it exactly as it would
# on a Linux machine. Add as many as you like; remove them when done.
#
#   tests/e2e/linux-nodes.sh add NAME [SETUP_FILE]   start a machine, run the node setup in it
#   tests/e2e/linux-nodes.sh ls                       list the machines
#   tests/e2e/linux-nodes.sh status NAME              the agent's status (node id, fingerprint)
#   tests/e2e/linux-nodes.sh log NAME                 the agent's recent log (shows the route: Direct or Relayed)
#   tests/e2e/linux-nodes.sh shell NAME               a root shell on the machine
#   tests/e2e/linux-nodes.sh rm NAME... | --all       remove machines
#
# SETUP_FILE defaults to spawn-node-setup-linux-x86_64 on your Desktop (made
# by the control setup or `spawn node-installer`). SPAWN_NODE_NETWORK puts
# new machines on that Docker network instead of the default one.
#
# The containers run privileged, because systemd needs it: use them only for
# testing. Removing a machine does not remove it from the control machine:
# it stays in `spawn ls` as offline.
set -euo pipefail
export MSYS_NO_PATHCONV=1

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
IMAGE=spawn-linux-node
LABEL=spawn.test-node
PREFIX=spawn-node-

usage() { sed -n '2,21p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
die() { printf 'linux-nodes: %s\n' "$*" >&2; exit 1; }
# Docker on Windows wants C:\... rather than /c/...
host_path() { cygpath -w "$1" 2>/dev/null || printf '%s' "$1"; }
container() {
    [[ $1 =~ ^[a-z0-9][a-z0-9-]*$ ]] || die "names use a-z, 0-9 and -: '$1'"
    printf '%s%s' "$PREFIX" "$1"
}
desktop() {
    local home=${USERPROFILE:-$HOME}
    home=$(cygpath -u "$home" 2>/dev/null || printf '%s' "$home")
    printf '%s/Desktop' "$home"
}

image() {
    docker image inspect "$IMAGE" >/dev/null 2>&1 && return
    echo "building the $IMAGE image (once)…"
    docker build -q -t "$IMAGE" -f "$(host_path "$ROOT/tests/e2e/linux-node.Dockerfile")" \
        "$(host_path "$ROOT/tests/e2e")" >/dev/null
}

add() {
    [ $# -ge 1 ] || usage
    local name=$1 c setup state node
    c=$(container "$name")
    setup=${2:-$(desktop)/spawn-node-setup-linux-x86_64}
    [ -f "$setup" ] || die "no node setup file at $setup (make one with \`spawn node-installer\`)"
    docker container inspect "$c" >/dev/null 2>&1 && die "$name already exists (remove it with: rm $name)"
    image

    echo "starting $name…"
    docker run -d --name "$c" --hostname "$name" --label "$LABEL=1" --privileged \
        ${SPAWN_NODE_NETWORK:+--network "$SPAWN_NODE_NETWORK"} "$IMAGE" >/dev/null
    state=$(timeout 90 docker exec "$c" systemctl is-system-running --wait 2>/dev/null || true)
    case $state in
        running | degraded) ;;
        *) docker logs "$c" 2>&1 | tail -20 >&2; die "systemd did not start in $name ('$state')" ;;
    esac

    echo "running the node setup in $name…"
    docker cp "$(host_path "$setup")" "$c:/root/spawn-node-setup" >/dev/null
    # The setup file carries an enrolment code: delete it once used.
    docker exec "$c" sh -c 'chmod +x /root/spawn-node-setup && /root/spawn-node-setup; s=$?; rm -f /root/spawn-node-setup; exit $s' \
        || die "the node setup failed in $name"
    node=$(docker exec "$c" cat /var/lib/spawn/node/node.id 2>/dev/null | tr -d '\r\n')

    cat <<EOF

$name is waiting for approval. On the control machine, check that the
fingerprint above matches \`spawn node pending\`, then approve it:
  spawn node approve ${node:-<node id>} --name "${name^^}" --device-type vm --purpose dev --reason "test container"
EOF
}

ls_nodes() {
    docker ps -a --filter "label=$LABEL" --format '{{.Names}}\t{{.Status}}' |
        sed "s/^$PREFIX//" | sort
}

remove() {
    [ $# -ge 1 ] || usage
    local names=()
    if [ "$1" = --all ]; then
        mapfile -t names < <(docker ps -aq --filter "label=$LABEL")
        [ ${#names[@]} -gt 0 ] || { echo "no machines"; return; }
    else
        for name in "$@"; do names+=("$(container "$name")"); done
    fi
    docker rm -f "${names[@]}" >/dev/null
    echo "removed ${#names[@]} machine(s); they stay in \`spawn ls\` as offline"
}

[ $# -ge 1 ] || usage
command=$1
shift
case $command in
    add) add "$@" ;;
    ls) ls_nodes ;;
    status) [ $# -eq 1 ] || usage; docker exec "$(container "$1")" spawn-agent status ;;
    log) [ $# -eq 1 ] || usage; docker exec "$(container "$1")" journalctl -u spawn-agent --no-pager -n 20 ;;
    shell) [ $# -eq 1 ] || usage; docker exec -it "$(container "$1")" bash ;;
    rm) remove "$@" ;;
    *) usage ;;
esac
