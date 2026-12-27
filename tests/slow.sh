#!/bin/bash
# A bad Wi-Fi: slow.sh <mbit> <delay ms> <loss %> <MB> <seconds>. How much of the link do we get, phone to laptop?
B=$PWD/target/release/yeet-cli; T=$(mktemp -d); N=$$; set -e
L=l$N; P=p$N
ip netns add $L; ip netns add $P; ip link add v$L type veth peer name v$P; ip link set v$L netns $L; ip link set v$P netns $P
ip -n $L addr add 192.168.77.2/24 brd + dev v$L; ip -n $P addr add 192.168.77.3/24 brd + dev v$P
for x in $L $P; do ip -n $x link set v$x up; ip -n $x link set lo up; ip netns exec $x tc qdisc add dev v$x root netem rate ${1}mbit delay ${2}ms loss $3% limit 200; done
mkfifo $T/l $T/p
ip netns exec $L $B $T/ld $T/lo Laptop desktop 0 <$T/l >$T/lout & ip netns exec $P $B $T/pd $T/po Phone phone 0 <$T/p >$T/pout & exec 3>$T/l 4>$T/p
echo '{"do":"open_pairing"}' >&3; sleep .7; U=$(sed -n 's/.*"uri":"\([^"]*\)".*/\1/p' $T/lout|head -1); echo "{\"do\":\"join_uri\",\"uri\":\"$U\"}" >&4; sleep 3
head -c ${4}000000 /dev/urandom > $T/f; echo "{\"do\":\"send\",\"files\":[{\"path\":\"$T/f\"}]}" >&4
for i in $(seq $5); do sleep 1; [ -n "$NUDGE" ] && [ $((i % NUDGE)) = 0 ] && echo '{"do":"nudge"}' >&4; grep -q '"state":"\(done\|failed\)"' $T/pout && break; done
G=$(grep '"sending":false' $T/lout | tail -1 | jq -r '"\(.state) \(.bytes/1e6|floor) of \(.total/1e6|floor) MB in \(.ms/1000|floor) s"')
echo "link ${1} Mbit/s ${2} ms ${3}% loss ${NUDGE:+nudge every $NUDGE s}: $G, dropped offline $(grep -c '"offline"' $T/lout)x, best possible $(echo "scale=2;$1/8"|bc) MB/s"
echo quit >&3; echo quit >&4; exec 3>&- 4>&-; wait; ip netns del $L; ip netns del $P; rm -rf $T
