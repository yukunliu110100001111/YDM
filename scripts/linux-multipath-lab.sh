#!/usr/bin/env bash
# Run only in a disposable Linux VM. Requires iproute2 and network namespaces.
# Usage: sudo bash scripts/linux-multipath-lab.sh TESTSERVER MULTIPATH_TEST_BINARY
# No external interfaces or downloads. Shaping applies only inside new namespaces.
set -euo pipefail
[[ $(uname -s) == Linux && $EUID == 0 && $# == 2 && -x $1 && -x $2 ]] || exit 2
server=$(realpath "$1")
testbin=$(realpath "$2")
client="ydm-c-$$"
gateway="ydm-g-$$"
origin="ydm-o-$$"
created=()
cleanup() {
  for ns in "${created[@]}"; do
    for pid in $(ip netns pids "$ns"); do kill "$pid" 2>/dev/null || true; done
    ip netns del "$ns"
  done
}
trap cleanup EXIT
for ns in "$client" "$gateway" "$origin"; do
  ip netns add "$ns"
  created+=("$ns")
  ip -n "$ns" link set lo up
done
# Same IPv4 subnet and gateway on two independent links, as with tethering.
# All routing changes are private to the three temporary namespaces.
ip -n "$gateway" addr add 10.77.0.1/32 dev lo
ip netns exec "$gateway" sysctl -qw net.ipv4.ip_forward=1
for lane in a b; do
  if [[ $lane == a ]]; then id=2; cap=24; else id=3; cap=40; fi
  ip -n "$client" link add "ydm$lane" type veth peer name "peer$lane" netns "$gateway"
  ip -n "$client" link set "ydm$lane" up
  ip -n "$gateway" link set "peer$lane" up
  ip -n "$client" addr add "10.77.0.$id/24" dev "ydm$lane" noprefixroute
  ip -n "$client" route add 10.77.0.0/24 dev "ydm$lane" table "$id"
  ip -n "$client" route add default via 10.77.0.1 dev "ydm$lane" table "$id"
  ip -n "$client" rule add from "10.77.0.$id" table "$id"
  ip -n "$gateway" route add "10.77.0.$id/32" dev "peer$lane"
  ip netns exec "$gateway" tc qdisc add dev "peer$lane" root tbf rate "${cap}mbit" burst 96kb latency 180ms
done
ip -n "$gateway" link add wan type veth peer name source netns "$origin"
ip -n "$gateway" link set wan up
ip -n "$gateway" addr add 192.0.2.2/24 dev wan
ip -n "$origin" link set source up
ip -n "$origin" addr add 192.0.2.1/24 dev source
ip -n "$origin" route add 10.77.0.0/24 via 192.0.2.2
run_as=()
if [[ -n ${SUDO_UID:-} && -n ${SUDO_GID:-} ]]; then
  run_as=(setpriv --reuid "$SUDO_UID" --regid "$SUDO_GID" --clear-groups)
fi
ip netns exec "$origin" "${run_as[@]}" "$server" --host 192.0.2.1 --port 8080 >/dev/null &
sleep 0.3
run_trial() {
  echo "Trial $1 $2"
  ip netns exec "$client" "${run_as[@]}" env YDM_LAB_CASE="$1" YDM_LAB_PATH="$2" "$testbin" --exact same_gateway_lab --ignored --nocapture
}
for cap in 200 32; do
  ip netns exec "$origin" tc qdisc replace dev source root tbf rate "${cap}mbit" burst 96kb latency 180ms
  for path in ydma ydmb both both ydmb ydma; do run_trial "$cap" "$path"; done
done
# Blackhole an in-flight link, then restore it for a fresh control.
ip netns exec "$origin" tc qdisc replace dev source root tbf rate 200mbit burst 96kb latency 180ms
(
  sleep 0.6
  ip netns exec "$gateway" tc qdisc replace dev peera root netem loss 100%
) &
drop=$!
run_trial interrupted both
wait "$drop"
ip netns exec "$gateway" tc qdisc replace dev peera root tbf rate 24mbit burst 96kb latency 180ms
run_trial restored both

# Drop and restore a path during one longer transfer. A new task must
# not be required for a healthy path to rejoin after the cooldown.
(
  sleep 0.6
  ip netns exec "$gateway" tc qdisc replace dev peera root netem loss 100%
  sleep 4.2
  ip netns exec "$gateway" tc qdisc replace dev peera root tbf rate 24mbit burst 96kb latency 180ms
) &
restore=$!
run_trial recovered both
wait "$restore"
