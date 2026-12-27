#!/bin/bash
# laptop and phone in separate network namespaces, laptop firewall drops all new inbound
set -e
B=$PWD/target/release/yeet-cli; T=$(mktemp -d)
ip netns add L; ip netns add P; ip link add vl type veth peer name vp
ip link set vl netns L; ip link set vp netns P
ip -n L addr add 192.168.77.2/24 brd + dev vl; ip -n P addr add 192.168.77.3/24 brd + dev vp
for n in L P; do ip -n $n link set lo up; done; ip -n L link set vl up; ip -n P link set vp up
if [ "$1" = fw ]; then ip netns exec L iptables -A INPUT -m state --state ESTABLISHED,RELATED -j ACCEPT; ip netns exec L iptables -A INPUT -p udp --sport 47631 -j ACCEPT; ip netns exec L iptables -A INPUT -j DROP; fi
mkfifo $T/l $T/p
ip netns exec L $B $T/ld $T/lo Laptop desktop 0 <$T/l >$T/lout & ip netns exec P $B $T/pd $T/po Phone phone 0 <$T/p >$T/pout &
exec 3>$T/l 4>$T/p
echo '{"do":"open_pairing"}' >&3; sleep 1
C=$(sed -n 's/.*"code":"\([0-9]*\)".*/\1/p' $T/lout|head -1); U=$(sed -n 's/.*"uri":"\([^"]*\)".*/\1/p' $T/lout|head -1)
if [ "$2" = typed ]; then echo "{\"do\":\"join_code\",\"code\":\"$C\"}" >&4; else echo "{\"do\":\"join_uri\",\"uri\":\"$U\"}" >&4; fi
for i in $(seq 25); do sleep 1; awk '/"online"/{f=1} END{exit !f}' $T/pout && break; done; echo "mode $1 $2: waited $i s"; cat $T/pout | cut -c1-200
echo quit >&3; echo quit >&4; exec 3>&- 4>&-; wait; ip netns del L; ip netns del P; rm -rf $T
