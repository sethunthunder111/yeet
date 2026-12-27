#!/bin/bash
# Both ends in their own network, joined by a cable that behaves like the A06's Wi-Fi.
# 347 Mbit/s down, 285 up (what Notebookcheck measured on an A06), 3 ms delay, 0.1% loss
B=$PWD/target/release/yeet-cli; T=$(mktemp -d); set -e
ip netns add L; ip netns add P; ip link add vl type veth peer name vp; ip link set vl netns L; ip link set vp netns P
ip -n L addr add 192.168.77.2/24 brd + dev vl; ip -n P addr add 192.168.77.3/24 brd + dev vp
ip -n L link set vl up; ip -n P link set vp up; ip -n L link set lo up; ip -n P link set lo up
ip netns exec L tc qdisc add dev vl root netem rate 347mbit delay 3ms loss $1% limit 2000 && ip netns exec P tc qdisc add dev vp root netem rate 285mbit delay 3ms loss $1% limit 2000
mkfifo $T/l $T/p
ip netns exec L $B $T/ld $T/lo Laptop desktop 0 <$T/l >$T/lout & ip netns exec P $B $T/pd $T/po Phone phone 0 <$T/p >$T/pout & exec 3>$T/l 4>$T/p
echo '{"do":"open_pairing"}' >&3; sleep .7; U=$(sed -n 's/.*"uri":"\([^"]*\)".*/\1/p' $T/lout|head -1); echo "{\"do\":\"join_uri\",\"uri\":\"$U\"}" >&4; sleep 2
head -c 400000000 /dev/urandom > $T/f
for fd in 3 4; do echo "{\"do\":\"send\",\"files\":[{\"path\":\"$T/f\"}]}" >&$fd; sleep 16; done
echo "loss $1%"; for f in lout pout; do awk '/"state":"done"/&&/"sending":true/' $T/$f | jq -r '"\(.total/.ms/1000) MB/s"'; done
echo quit >&3; echo quit >&4; exec 3>&- 4>&-; wait; ip netns del L; ip netns del P; rm -rf $T
