#!/usr/bin/env sh
set -e

cargo build
cargo build --release

boot_version=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml)
boot_banner="Aegis Kernel v$boot_version booted on AArch64 (EL1)"
allowed_qemu_notice=""
if [ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] &&
    [ "$(sysctl -n hw.pagesize)" = 16384 ]; then
    allowed_qemu_notice="qemu-system-aarch64: warning: Balloon used with backing page size > 4kiB, this may not be reliable"
fi
kernel="${CARGO_TARGET_DIR:-target}/aarch64-unknown-none/debug/aegis"
case "$kernel" in
    /*) ;;
    *) kernel="$PWD/$kernel" ;;
esac

tmpdir=$(mktemp -d)
fifo="$tmpdir/qemu.in"
qemu_pid=""
feeder_pid=""
watchdog_pid=""

stop_job() {
    if [ -n "$1" ]; then
        pkill -P "$1" 2>/dev/null || true
        kill "$1" 2>/dev/null || true
        wait "$1" 2>/dev/null || true
    fi
}

cleanup() {
    stop_job "$watchdog_pid"
    stop_job "$feeder_pid"
    stop_job "$qemu_pid"
    rm -f "$tmpdir/boot1.log" "$tmpdir/boot2.log" "$tmpdir/boot1.console.log" \
        "$tmpdir/boot2.console.log" "$fifo" "$tmpdir/disk.img" "$tmpdir/scripts" "$tmpdir/user"
    rmdir "$tmpdir"
}
trap cleanup EXIT
trap 'exit 1' INT TERM

ln -s "$PWD/scripts" "$tmpdir/scripts"
ln -s "$PWD/user" "$tmpdir/user"
mkfifo "$fifo"

fail() {
    printf 'FAIL: %s\n' "$1" >&2
    cat "$log" >&2
    exit 1
}

assert_contains() {
    grep -Fq "$1" "$log" || fail "expected output missing: $1"
}

assert_line() {
    tr -d '\r' < "$log" | grep -Fxq "$1" || fail "expected line missing: $1"
}

assert_no_warnings() {
    if awk -v allowed="$allowed_qemu_notice" '
        { sub(/\r$/, "") }
        $0 != allowed && tolower($0) ~ /warning:/ { exit 1 }
    ' "$log"; then
        return
    fi
    if [ -n "$qemu_pid" ]; then
        kill "$qemu_pid" 2>/dev/null || true
    fi
    fail "unexpected warning"
}

command_output() {
    awk -v command="$1" -v occurrence="${2:-1}" -v allowed="$allowed_qemu_notice" '
        { sub(/\r$/, "") }
        allowed != "" && $0 == allowed { next }
        capture && /^(aegis|sh)> / { exit }
        capture { print }
        $0 == command && ++seen == occurrence { capture = 1 }
    ' "$log"
}

assert_command_output() {
    output=$(command_output "$1")
    [ "$output" = "$2" ] || fail "unexpected output for $1: $output"
}

assert_rand_output() {
    if ! command_output "$1" | awk '
        length($0) != 18 || $0 !~ /^0x[0-9a-f]+$/ { bad = 1 }
        END { exit (bad || NR != 2) }
    '; then
        fail "expected two 64-bit hex words after $1"
    fi
}

assert_gateway_ping() {
    ping_output=$(command_output "$1")
    for seq in 1 2; do
        if ! printf '%s\n' "$ping_output" | grep -Eq "^64 bytes from 10\.0\.2\.2: icmp_seq=$seq time=[0-9]+ ms$"; then
            fail "expected gateway ping reply for sequence $seq after $1"
        fi
    done
    if ! printf '%s\n' "$ping_output" | grep -Fxq "2 packets transmitted, 2 received, 0% packet loss"; then
        fail "expected both gateway pings to succeed after $1"
    fi
}

wait_for_log() {
    ticks=0
    while [ "$ticks" -lt 200 ]; do
        assert_no_warnings
        if [ "$(grep -Fc "$1" "$log")" -ge "${2:-1}" ]; then
            return 0
        fi
        sleep 0.1
        ticks=$((ticks + 1))
    done
    printf 'Timed out waiting for %s\n' "$1" >&2
    return 1
}

send_line() {
    serial_pending=$1
    while [ -n "$serial_pending" ]; do
        serial_tail=${serial_pending#?}
        printf '%s' "${serial_pending%"$serial_tail"}"
        serial_pending=$serial_tail
        sleep 0.005
    done
    printf '\n'
}

run_command() {
    wait_for_log "aegis> " "$prompt"
    send_line "$1"
    prompt=$((prompt + 1))
}

run_shell_command() {
    wait_for_log "sh> " "$shell_prompt"
    send_line "$1"
    shell_prompt=$((shell_prompt + 1))
}

boot_one() {
    run_command "netinfo"
    run_command "ping 10.0.2.2 2"
    run_command "fsinfo"
    run_command "write persist.txt hello-aegis-fs"
    run_command "append persist.txt -v2"
    run_command "cat persist.txt"
    run_command "vmstat"
    run_command "balloon inflate 8"
    run_command "balloon status"
    run_command "meminfo"
    run_command "balloon deflate 8"
    run_command "balloon"
    run_command "meminfo"
    run_command "halt"
}

boot_two() {
    run_command "ls"
    run_command "cat persist.txt"
    run_command "rm persist.txt"
    run_command "ls"

    for cmd in "info" "meminfo" "cpuinfo" "ps" "blkinfo" "rand 2" "cat motd.txt" "exec hello.elf"; do
        run_command "$cmd"
    done

    wait_for_log "[exec] exited with code 0"
    run_command "exec-stress 4"
    wait_for_log "[exec-stress] completed 4/4 processes (ok=4, err=0)"

    run_command "meminfo"
    wait_for_log "used      : 0 frames" 2
    run_command "exec missing.elf"
    wait_for_log "exec: fs: file not found"
    run_command "exec sh.elf"

    shell_prompt=1
    run_shell_command "vmstat.elf"
    run_shell_command "vmstat.elf --balloon-test"
    run_shell_command "ps.elf"
    run_shell_command "sleep.elf 40"
    run_shell_command "sleep.elf 5000 &"
    run_shell_command "jobs"
    background_pid=$(command_output "sh> sleep.elf 5000 &" | awk '/^\[bg\] pid=[1-9][0-9]*$/ { print substr($2, 5) }')
    [ -n "$background_pid" ] || fail "expected a PID for the background sleep"
    run_shell_command "ps.elf"
    run_shell_command "kill $background_pid 9"
    run_shell_command "wait"
    run_shell_command "jobs"
    run_shell_command "sleep.elf 1s | echo.elf pipeline-tail > bg.out &"
    wait_for_log "sh> " "$shell_prompt"
    pipeline_pid=$(command_output "sh> sleep.elf 1s | echo.elf pipeline-tail > bg.out &" | awk '/^\[bg\] pid=[1-9][0-9]*$/ { print substr($2, 5) }')
    [ -n "$pipeline_pid" ] || fail "expected a PID for the background pipeline"
    run_shell_command "wait $pipeline_pid"
    run_shell_command "cat bg.out"
    run_shell_command "rm bg.out"
    run_shell_command "sleep.elf 0ms"

    for cmd in \
        "help" \
        "pid" \
        "free.elf" \
        "memtest.elf" \
        "netinfo" \
        "ping.elf 10.0.2.2 2" \
        "echo hello from el0 shell" \
        "cat motd.txt" \
        "ls.elf" \
        "ls" \
        "run echo.elf alpha beta gamma" \
        "echo.elf alpha beta gamma | wc.elf" \
        "cat.elf motd.txt | wc.elf" \
        "cat.elf < readme.txt" \
        "cat.elf motd.txt readme.txt" \
        "cat.elf missing.txt" \
        "kill 9999" \
        "kill 9999 2" \
        "touch el0note.txt" \
        "fsinfo" \
        "append el0note.txt contents-that-touch-must-preserve" \
        "touch el0note.txt" \
        "cat el0note.txt" \
        "write el0note.txt hello-from-el0" \
        "append el0note.txt -userspace" \
        "cat el0note.txt" \
        "rm el0note.txt" \
        "cat el0note.txt" \
        "rm el0note.txt" \
        "uptime" \
        "run hello.elf" \
        "pipetest" \
        "rand 2" \
        "echo one two three | wc.elf" \
        "cat motd.txt | wc.elf > wc.out" \
        "cat wc.out" \
        "rm wc.out" \
        "wc.elf < motd.txt" \
        "echo first > pipe_redir.txt" \
        "echo second >> pipe_redir.txt" \
        "cat pipe_redir.txt" \
        "rm pipe_redir.txt" \
        "rand 16 > stream.txt" \
        "rand 16 >> stream.txt" \
        "rand 16 >> stream.txt" \
        "rand 16 >> stream.txt" \
        "cat stream.txt | cat | wc.elf" \
        "rm stream.txt"
    do
        run_shell_command "$cmd"
    done

    for cmd in \
        "mkdir.elf work" \
        "cd work" \
        "pwd" \
        "echo.elf nested-ok > note.txt" \
        "mv.elf note.txt moved.txt" \
        "ls.elf" \
        "cat.elf moved.txt" \
        "touch empty.txt" \
        "ls.elf ." \
        "ls.elf .." \
        "rm empty.txt" \
        "rm moved.txt" \
        "cd /" \
        "pwd" \
        "rmdir.elf work" \
        "ls.elf work"
    do
        run_shell_command "$cmd"
    done

    run_shell_command "run cat.elf"
    wait_for_log "sh> run cat.elf"
    send_line "foreground-cat-ready"
    wait_for_log "foreground-cat-ready"
    printf '\003'
    run_shell_command "echo shell survived Ctrl-C"
    run_shell_command "exit"

    wait_for_log "[exec] exited with code 0" 2
    run_command "meminfo"
    wait_for_log "used      : 0 frames" 3
    run_command "halt"
}

run_boot() {
    log="$tmpdir/$1.log"
    : > "$log"
    (
        cd "$tmpdir"
        AEGIS_VIRTIO_CONSOLE_LOG="$1.console.log" exec ./scripts/run-qemu.sh "$kernel"
    ) < "$fifo" > "$log" 2>&1 &
    qemu_pid=$!

    (
        prompt=1
        "$2"
    ) > "$fifo" &
    feeder_pid=$!

    (
        sleep 35
        pkill -P "$qemu_pid" 2>/dev/null || true
        kill -TERM "$qemu_pid" 2>/dev/null || true
        sleep 1
        pkill -KILL -P "$qemu_pid" 2>/dev/null || true
        kill -KILL "$qemu_pid" 2>/dev/null || true
    ) >/dev/null 2>&1 &
    watchdog_pid=$!

    if wait "$qemu_pid"; then
        qemu_status=0
    else
        qemu_status=$?
    fi
    qemu_pid=""
    stop_job "$watchdog_pid"
    watchdog_pid=""
    assert_no_warnings
    if [ "$qemu_status" -ne 0 ]; then
        fail "QEMU exited with status $qemu_status"
    fi
    if ! wait "$feeder_pid"; then
        feeder_pid=""
        fail "command feeder exited early"
    fi
    feeder_pid=""

    assert_contains "[net] virtio-net initialized mac="
    assert_contains "[fs] mounted AegisFS"
    assert_contains "[rng] virtio-rng initialized"
    assert_line "$boot_banner"
    assert_line "[virtio] balloon initialized"
    assert_line "[virtio] console initialized"
    if ! printf '%s\n' "$boot_banner" | cmp -s - "$tmpdir/$1.console.log"; then
        fail "expected the boot banner on the VirtIO console"
    fi
    assert_contains "Halting via PSCI..."
}

run_boot boot1 boot_one
if ! command_output "aegis> netinfo" | grep -Fq "10.0.2.15/24"; then
    fail "expected guest IPv4 address from netinfo"
fi
assert_gateway_ping "aegis> ping 10.0.2.2 2"
assert_contains "AegisFS: 512 sectors"
assert_line "hello-aegis-fs-v2"
vmstat=$(command_output "aegis> vmstat")
for device in virtio-blk virtio-rng virtio-net virtio-console virtio-balloon; do
    if ! printf '%s\n' "$vmstat" | grep -Fxq "$device: active"; then
        fail "expected $device to be active in vmstat"
    fi
done
if ! printf '%s\n' "$vmstat" | grep -Fxq "  TX bytes: $((${#boot_banner} + 1))" ||
    ! printf '%s\n' "$vmstat" | grep -Fxq "  TX batches: 1"; then
    fail "expected one VirtIO console TX batch containing the complete boot banner"
fi

balloon_inflated="virtio-balloon: active
  inflated: 8 pages
  target: 0 pages
  reclaimed: 32 KiB"
balloon_empty="virtio-balloon: active
  inflated: 0 pages
  target: 0 pages
  reclaimed: 0 KiB"
assert_command_output "aegis> balloon inflate 8" "inflated 8 pages (32 KiB)
$balloon_inflated"
assert_command_output "aegis> balloon status" "$balloon_inflated"
if ! command_output "aegis> meminfo" | grep -Fxq "  used      : 8 frames"; then
    fail "expected 8 used PMM frames while the balloon is inflated"
fi
assert_command_output "aegis> balloon deflate 8" "deflated 8 pages (32 KiB)
$balloon_empty"
assert_command_output "aegis> balloon" "$balloon_empty"
if ! command_output "aegis> meminfo" 2 | grep -Fxq "  used      : 0 frames"; then
    fail "expected 0 used PMM frames after balloon deflation and before halt"
fi

run_boot boot2 boot_two
assert_line "hello-aegis-fs-v2"
if ! awk '
    { sub(/\r$/, "") }
    /^aegis> / {
        listing = ($0 == "aegis> ls")
        if (listing) ++lists
    }
    listing && $1 == "FILE" && $3 == "persist.txt" { size[lists] = $2 }
    END { exit !(lists == 2 && size[1] == 17 && !(2 in size)) }
' "$log"; then
    fail "expected persist.txt in the first listing only"
fi

assert_contains "active cores: 4/4"
if ! command_output "aegis> info" | grep -Fxq "Aegis v0.15.0 (aarch64-unknown-none)"; then
    fail "expected Aegis v0.15.0 from info"
fi
assert_contains "KernelVMA  : 0xFFFF_FF80_4008_0000 (TTBR1_EL1)"
assert_contains "[pmm]"
assert_contains "0 frames leaked"
assert_contains "managed   :"
assert_contains "online: 4/4"
assert_contains "sectors  : 512 (512 B each)"
assert_rand_output "aegis> rand 2"
assert_contains "Welcome to Aegis"
assert_contains "[exec] exited with code 0"
assert_contains "[exec-stress] completed 4/4 processes (ok=4, err=0)"
post_stress=$(awk '/^aegis> exec sh\.elf/ { exit } /\[exec-stress\] completed 4\/4 processes \(ok=4, err=0\)/ { found = 1 } found' "$log")
if ! printf '%s\n' "$post_stress" | grep -Eq 'used[[:space:]]*:[[:space:]]*0 frames'; then
    echo "FAIL: expected 0 used PMM frames after exec-stress 4" >&2
    cat "$log" >&2
    exit 1
fi
assert_contains "exec: fs: file not found"

shell_output=$(awk '
    /^Aegis EL0 shell/ { in_shell = 1 }
    in_shell { sub(/\r$/, ""); print }
    in_shell && /^\[exec\] exited with code 0$/ { exit }
' "$log")

assert_shell_line() {
    if ! printf '%s\n' "$shell_output" | grep -Fxq "$1"; then
        echo "FAIL: expected EL0 shell output missing: $1" >&2
        cat "$log" >&2
        exit 1
    fi
}

assert_shell_line "Aegis EL0 shell (sh.elf) — type 'help'"
el0_vmstat="virtio-blk: active
virtio-rng: active
virtio-net: active
virtio-console: active
  TX bytes: $((${#boot_banner} + 1))
  TX batches: 1
  RX bytes: 0
virtio-balloon: active
  inflated: 0 pages
  target: 0 pages"
assert_command_output "sh> vmstat.elf" "$el0_vmstat"
assert_command_output "sh> vmstat.elf --balloon-test" "$el0_vmstat
[vmstat] balloon-ok"
for command in "help" "echo <text>" "fsinfo" "ls" "cd [path]" "pwd" "cat <file>" "touch <file>" \
    "write <file> <text>" "append <file> <text>" "rm <file>" \
    "uptime" "pid" "netinfo" "rand [N]" "run <file> [args ...]" "kill <pid> [sig]" \
    "jobs" "wait [pid]" "pipetest" "exit [code]" "cmd1 | cmd2" "cmd &"; do
    assert_shell_line "$command"
done
pid=$(command_output "sh> pid")
if ! printf '%s\n' "$pid" | grep -Exq '\[sh\] pid=[1-9][0-9]*'; then
    fail "expected a positive process ID from pid"
fi
if ! command_output "sh> ps.elf" | awk -v shell_pid="${pid#*pid=}" '
    NR == 1 && $0 == "PID  PPID  STATE    MEM      COMMAND" { header = 1 }
    $1 == shell_pid && $2 == 0 && $3 ~ /^(RUN|READY|BLOCK)$/ &&
        $4 > 0 && $4 % 4 == 0 && $5 == "KiB" && $6 == "sh.elf" { shell = 1 }
    END { exit !(header && shell) }
'; then
    fail "expected the process table header and shell row from ps.elf"
fi
assert_command_output "sh> sleep.elf 40" ""
background=$(command_output "sh> sleep.elf 5000 &")
if ! printf '%s\n' "$background" | grep -Exq '\[bg\] pid=[1-9][0-9]*'; then
    fail "expected sleep.elf to start in the background"
fi
background_pid=${background#*pid=}
assert_command_output "sh> jobs" "[bg] pid=$background_pid"
if ! command_output "sh> ps.elf" 2 | awk -v sleep_pid="$background_pid" -v shell_pid="${pid#*pid=}" '
    $1 == sleep_pid && $2 == shell_pid && $3 ~ /^(RUN|READY|BLOCK)$/ &&
        $4 > 0 && $4 % 4 == 0 && $5 == "KiB" && $6 == "sleep.elf" { found = 1 }
    END { exit !found }
'; then
    fail "expected the background sleep to appear in ps.elf"
fi
completion=$(command_output "sh> kill $background_pid 9"; command_output "sh> wait")
if [ "$(printf '%s\n' "$completion" | sed '/^$/d')" != "[done] pid=$background_pid status=-137" ]; then
    fail "expected the killed background sleep to be reaped with status -137"
fi
if [ -n "$(command_output "sh> jobs" 2)" ]; then
    fail "expected jobs to be empty after reaping the background sleep"
fi
pipeline=$(command_output "sh> sleep.elf 1s | echo.elf pipeline-tail > bg.out &")
if ! printf '%s\n' "$pipeline" | grep -Exq '\[bg\] pid=[1-9][0-9]*'; then
    fail "expected the background pipeline to start"
fi
pipeline_pid=${pipeline#*pid=}
assert_command_output "sh> wait $pipeline_pid" "[done] pid=$pipeline_pid status=0"
assert_command_output "sh> cat bg.out" "pipeline-tail"
assert_command_output "sh> sleep.elf 0ms" "usage: sleep.elf <duration>[ms|s]
[sh] process exited with code 1"
if ! command_output "sh> free.elf" | awk '
    NR <= 3 {
        if ($0 !~ /^(total|used|free): [0-9]+ frames \([0-9]+ KiB\)$/ || substr($4, 2) != $2 * 4) {
            bad = 1
        }
        label[NR] = $1
        frames[NR] = $2
    }
    NR == 4 && $0 != "cpus: 4 online" { bad = 1 }
    NR == 5 && $0 !~ /^uptime: [0-9]+ ms$/ { bad = 1 }
    END {
        exit (bad || NR != 5 || label[1] != "total:" || label[2] != "used:" ||
            label[3] != "free:" || frames[1] != frames[2] + frames[3])
    }
'; then
    fail "expected frame counts, 4 online CPUs, and uptime from free.elf"
fi
if ! command_output "sh> memtest.elf" | awk '
    NR == 1 && /^\[user\] fault pid=[1-9][0-9]* ec=0x24 far=0x[0-9a-f]+ \(SIGSEGV\)$/ { fault = 1 }
    NR == 2 && $0 == "[memtest] ok" { passed = 1 }
    END { exit !(NR == 2 && fault && passed) }
'; then
    fail "expected the EL0 data abort and [memtest] ok from memtest.elf"
fi
el0_netinfo=$(command_output "sh> netinfo")
if ! printf '%s\n' "$el0_netinfo" | grep -Fxq "virtio-net: up" ||
    ! printf '%s\n' "$el0_netinfo" | grep -Eq '^  MAC     : ([0-9a-f]{2}:){5}[0-9a-f]{2}$' ||
    ! printf '%s\n' "$el0_netinfo" | grep -Fxq "  IPv4    : 10.0.2.15/24" ||
    ! printf '%s\n' "$el0_netinfo" | grep -Fxq "  gateway : 10.0.2.2"; then
    fail "expected an active interface, MAC, guest IPv4 address, and gateway from EL0 netinfo"
fi
assert_gateway_ping "sh> ping.elf 10.0.2.2 2"
assert_shell_line "hello from el0 shell"
assert_shell_line "Welcome to Aegis!"
if ! command_output "sh> fsinfo" | grep -Eq '^AegisFS: 512 sectors \([0-9]+ used, [0-9]+ free\), 18/32 files$'; then
    fail "expected EL0 fsinfo to count the file created by touch"
fi
assert_shell_line "contents-that-touch-must-preserve"
assert_shell_line "hello-from-el0-userspace"
assert_shell_line "cat: cannot open el0note.txt (-2)"
assert_shell_line "rm: cannot remove el0note.txt (-2)"
if ! printf '%s\n' "$shell_output" | grep -Eq '^uptime: [0-9]+ ms$'; then
    echo "FAIL: expected uptime in milliseconds from the EL0 shell" >&2
    cat "$log" >&2
    exit 1
fi
assert_shell_line "Hello from EL0 userspace!"
assert_shell_line "[sh] exited with code 0"
assert_shell_line "[pipetest] ok"
assert_shell_line "[exec] exited with code 0"
assert_rand_output "sh> rand 2"
listing=$(command_output "sh> ls.elf")
for file in echo.elf cat.elf ls.elf wc.elf sh.elf hello.elf free.elf memtest.elf ping.elf ps.elf sleep.elf mkdir.elf rmdir.elf mv.elf vmstat.elf; do
    if ! printf '%s\n' "$listing" | awk -v name="$file" '
        $1 == name && $2 ~ /^\([0-9]+$/ && $3 == "bytes)" && NF == 3 { found = 1 }
        END { exit !found }
    '; then
        fail "expected ls.elf to list $file with its byte size"
    fi
done
assert_command_output "sh> ls" "$listing"
assert_command_output "sh> run echo.elf alpha beta gamma" "alpha beta gamma
[sh] exited with code 0"
assert_command_output "sh> echo.elf alpha beta gamma | wc.elf" "1 3 17"
assert_command_output "sh> cat.elf motd.txt | wc.elf" "1 3 18"
assert_command_output "sh> cat.elf < readme.txt" "Use touch, write, append, and rm to manage files in AegisFS."
assert_command_output "sh> cat.elf motd.txt readme.txt" "Welcome to Aegis!
Use touch, write, append, and rm to manage files in AegisFS."
assert_command_output "sh> cat.elf missing.txt" "cat: cannot open missing.txt
[sh] process exited with code 1"
assert_command_output "sh> kill 9999" "kill: cannot signal 9999 (-3)"
assert_command_output "sh> kill 9999 2" "kill: cannot signal 9999 (-3)"
assert_command_output "sh> run cat.elf" "foreground-cat-ready
[sh] exited with code -130"
assert_command_output "sh> echo shell survived Ctrl-C" "shell survived Ctrl-C"
assert_command_output "sh> echo one two three | wc.elf" "1 3 14"
assert_command_output "sh> cat motd.txt | wc.elf > wc.out" ""
assert_command_output "sh> cat wc.out" "1 3 18"
assert_command_output "sh> rm wc.out" ""
assert_command_output "sh> wc.elf < motd.txt" "1 3 18"
assert_command_output "sh> echo first > pipe_redir.txt" ""
assert_command_output "sh> echo second >> pipe_redir.txt" ""
assert_command_output "sh> cat pipe_redir.txt" "first
second"
assert_command_output "sh> rm pipe_redir.txt" ""
assert_command_output "sh> cat stream.txt | cat | wc.elf" "64 64 1216"
assert_command_output "sh> mkdir.elf work" ""
assert_command_output "sh> cd work" ""
assert_command_output "sh> pwd" "/work"
assert_command_output "sh> echo.elf nested-ok > note.txt" ""
assert_command_output "sh> mv.elf note.txt moved.txt" ""
if [ "$(command_output "sh> ls.elf" 2)" != "moved.txt  (10 bytes)" ]; then
    fail "expected only moved.txt in the working directory"
fi
assert_command_output "sh> cat.elf moved.txt" "nested-ok"
assert_command_output "sh> ls.elf ." "moved.txt  (10 bytes)
empty.txt  (0 bytes)"
if ! command_output "sh> ls.elf .." | grep -Fxq 'work/  <DIR>'; then
    fail "expected ls.elf .. to list work as a directory"
fi
assert_command_output "sh> rm moved.txt" ""
assert_command_output "sh> cd /" ""
if [ "$(command_output "sh> pwd" 2)" != / ]; then
    fail "expected the root working directory after cd /"
fi
assert_command_output "sh> rmdir.elf work" ""
assert_command_output "sh> ls.elf work" "ls: cannot open directory work (-2)
[sh] process exited with code 1"

post_shell_meminfo=$(awk '
    { sub(/\r$/, "") }
    $0 == "sh> exit" { saw_exit = 1 }
    saw_exit && $0 == "[exec] exited with code 0" { exited = 1 }
    exited && $0 == "aegis> meminfo" { in_meminfo = 1; next }
    in_meminfo { print }
    in_meminfo && /^aegis> / { exit }
' "$log")
if ! printf '%s\n' "$post_shell_meminfo" | grep -Eq '^ *used *: *0 frames$'; then
    echo "FAIL: expected 0 used PMM frames after sh.elf and its children exited" >&2
    cat "$log" >&2
    exit 1
fi
if ! printf '%s\n' "$post_shell_meminfo" | grep -Fxq 'aegis> halt'; then
    echo "FAIL: expected halt immediately after final meminfo" >&2
    cat "$log" >&2
    exit 1
fi
echo "PASS: VirtIO-Balloon inflate/deflate and PMM accounting, VirtIO-Console batched output, EL0 vmstat.elf and SYS_BALLOON, VirtIO-Net ARP and ICMP, EL0 netinfo and ping.elf, AegisFS persistence, directories and cwd, higher-half SMP and PMM, VirtIO-RNG, EL0 argv and pipelines, kill, Ctrl-C, PID, sysinfo, mmap, mprotect, EL0 fault reclamation, ps.elf, sleep.elf, and background jobs"
