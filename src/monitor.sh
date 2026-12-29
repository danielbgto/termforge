# Read-only Linux samples. The caller supplies only bounded integers.
export LC_ALL=C
delay=$1
mask=$2
test -r /proc/stat && test -r /proc/net/dev || exit 2
host=$(hostname 2>/dev/null || uname -n)
enabled() { [ $((mask & $1)) -ne 0 ]; }
# Pick a single routing layer by default. Physical mode counts hardware
# endpoints only (not their bond, bridge, VLAN or virtual peers).
mode=${3:-0}
interfaces=
case "$mode" in
    1)
        for nic in /sys/class/net/*; do
            [ -e "$nic/device" ] || continue
            interfaces="${interfaces:+$interfaces }${nic##*/}"
        done ;;
    2) interfaces=${4:-} ;;
    3) interfaces=ALL ;;
    *)
        peer=${SSH_CONNECTION%% *}
        if command -v ip >/dev/null 2>&1; then
            case "$mode:$peer" in
                4:|*[!0-9a-fA-F.:]*) ;;
                4:*) interfaces=$(ip route get "$peer" 2>/dev/null | awk '{for(i=1;i<NF;i++) if($i=="dev"){print $(i+1);exit}}') ;;
            esac
            if [ -z "$interfaces" ]; then
                for family in -4 -6; do
                    interfaces=$(ip "$family" route show default 2>/dev/null | awk '
                        $1=="default" {dev=""; metric=0
                            for(i=1;i<NF;i++){
                                if($i=="dev") dev=$(i+1)
                                if($i=="metric") metric=$(i+1)+0
                            }
                            if(dev!="" && dev!="lo" && (!best || metric<m)){best=dev;m=metric}
                        } END{print best}')
                    [ -z "$interfaces" ] || break
                done
            fi
        fi
        if [ -z "$interfaces" ]; then
            interfaces=$(awk '$1!="lo" && $2=="00000000" && $8=="00000000" && (!best || $7+0<m) {best=$1;m=$7+0} END{print best}' /proc/net/route 2>/dev/null)
        fi ;;
esac
[ -n "$interfaces" ] || interfaces=unavailable
snapshot() {
    awk -v names="$interfaces" -v mode="$mode" '
    BEGIN{split(names,parts," ");for(k in parts) selected[parts[k]]=1}
    $1=="cpu" {for(i=2;i<=9;i++) total+=$i;idle=$5+$6}
    $1=="MemTotal:" {mem=$2}
    $1=="MemAvailable:" {avail=$2}
    FILENAME=="/proc/net/dev" && $1~/:$/ && NF==17 {
        sub(/:$/,"",$1)
        if((mode==3 && $1!="lo") || (mode!=3 && ($1 in selected))) {rx+=$2;tx+=$10;found=1}
    }
    FILENAME=="/proc/uptime" {up=$1}
    END{printf "%.0f %.0f %.0f %.0f %.0f %.0f %.2f %d\n",total,idle,mem,avail,rx,tx,up,found}
    ' /proc/stat /proc/meminfo /proc/net/dev /proc/uptime
}
set -- $(snapshot)
last=$1; idle=$2; rx=$5; tx=$6; up=$7
sleep 1
while : ; do
    set -- $(snapshot)
    cpu=-; ram=-; net=-; uptime=-; users=-; disks=-
    if enabled 1; then cpu=$(awk -v d="$(($1-last))" -v i="$(($2-idle))" 'BEGIN{printf "CPU %.0f%%",(d>0?100*(d-i)/d:0)}'); fi
    if enabled 2; then ram=$(awk -v m="$3" -v a="$4" 'BEGIN{printf "RAM %.1f / %.1f GiB",(m-a)/1048576,m/1048576}'); fi
    if enabled 4; then
        if [ "$8" != 1 ]; then net="Down —  Up — · $interfaces"
        else net=$(awk -v r="$(($5-rx))" -v t="$(($6-tx))" -v now="$7" -v old="$up" 'BEGIN{d=now-old;if(d>0)printf "Down %.2f  Up %.2f MiB/s",(r<0?0:r)/1048576/d,(t<0?0:t)/1048576/d}'); net="$net · $interfaces"; fi
    fi
    if enabled 8; then uptime=$(awk -v n="$7" 'BEGIN{printf "Uptime %dd %dh %dm",n/86400,n/3600%24,n/60%60}'); fi
    if enabled 16; then users=$(who 2>/dev/null | awk '!seen[$1]++ && n++<10 {s=s" "$1} END{print "Users" (s?s:" —")}'); fi
    if enabled 32; then disks=$(df -lP -x tmpfs -x devtmpfs -x squashfs 2>/dev/null | awk 'NR>1 && NR<18 && match($0,/ [0-9]+% +\//) {s=substr($0,RSTART+1,RLENGTH-1);split(s,p," ");printf "%s %s  ",substr($0,RSTART+RLENGTH-1),p[1]}'); fi
    printf 'TF18\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$host" "$cpu" "$ram" "$net" "$uptime" "$users" "$disks" || exit
    last=$1; idle=$2; rx=$5; tx=$6; up=$7
    sleep "$delay"
done
