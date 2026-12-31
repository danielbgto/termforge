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
# One program reads and prints everything. A sample then needs only one more process,
# the one that waits. Users and disks change slowly, so ask for them every ten seconds.
exec awk -v host="$host" -v names="$interfaces" -v mode="$mode" -v mask="$mask" -v delay="$delay" '
function enabled(bit) {return int(mask/bit)%2}
function run(command,  line) {while ((command | getline line)>0); close(command)}
function sample(  line,f,n,i) {
    total=idle=mem=avail=rx=tx=up=found=0
    while ((getline line < "/proc/stat")>0) if (line ~ /^cpu /) {
        n=split(line,f," ")
        for (i=2;i<=9 && i<=n;i++) total+=f[i]
        idle=f[5]+f[6]
        break
    }
    close("/proc/stat")
    while ((getline line < "/proc/meminfo")>0) {
        split(line,f," ")
        if (f[1]=="MemTotal:") mem=f[2]
        if (f[1]=="MemAvailable:") {avail=f[2];break}
    }
    close("/proc/meminfo")
    while ((getline line < "/proc/net/dev")>0) if (split(line,f," ")==17 && f[1] ~ /:$/) {
        sub(/:$/,"",f[1])
        if ((mode==3 && f[1]!="lo") || (mode!=3 && (f[1] in chosen))) {rx+=f[2];tx+=f[10];found=1}
    }
    close("/proc/net/dev")
    if ((getline line < "/proc/uptime")>0) {split(line,f," ");up=f[1]}
    close("/proc/uptime")
}
function people(  command,line,f,seen,n,text) {
    command="exec who 2>/dev/null"
    while ((command | getline line)>0) {
        split(line,f," ")
        if (!(f[1] in seen) && n<10) {seen[f[1]]=1;n++;text=text " " f[1]}
    }
    close(command)
    return "Users" (text ? text : " —")
}
function storage(  command,line,f,n,text) {
    command="exec df -lP -x tmpfs -x devtmpfs -x squashfs 2>/dev/null"
    while ((command | getline line)>0) if (++n>1 && n<18 && match(line,/ [0-9]+% +\//)) {
        split(substr(line,RSTART+1,RLENGTH-1),f," ")
        text=text substr(line,RSTART+RLENGTH-1) " " f[1] "  "
    }
    close(command)
    return text
}
BEGIN {
    n=split(names,part," ")
    for (i=1;i<=n;i++) chosen[part[i]]=1
    users=disks="-"
    slow=int((9+delay)/delay)
    sample()
    for (round=0;;round++) {
        old_total=total;old_idle=idle;old_rx=rx;old_tx=tx;old_up=up
        run("exec sleep " (round ? delay : 1))
        sample()
        cpu=ram=net=uptime="-"
        busy=total-old_total
        if (enabled(1)) cpu=sprintf("CPU %.0f%%",busy>0 ? 100*(busy-(idle-old_idle))/busy : 0)
        if (enabled(2)) ram=sprintf("RAM %.1f / %.1f GiB",(mem-avail)/1048576,mem/1048576)
        if (enabled(4)) {
            time=up-old_up
            net="Down —  Up —"
            if (found && time>0) net=sprintf("Down %.2f  Up %.2f MiB/s",(rx<old_rx ? 0 : rx-old_rx)/1048576/time,(tx<old_tx ? 0 : tx-old_tx)/1048576/time)
            net=net " · " names
        }
        if (enabled(8)) uptime=sprintf("Uptime %dd %dh %dm",up/86400,up/3600%24,up/60%60)
        if (round%slow==0) {
            if (enabled(16)) users=people()
            if (enabled(32)) disks=storage()
        }
        printf "TF18\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n",host,cpu,ram,net,uptime,users,disks
        fflush()
    }
}'
