#!/bin/sh
# Copies the few files GameCore's hardware detection reads from this machine into
# tests/fixtures/hardware/<name>/, as a tree `gamecore hardware --root` and the tests can use.
# Needs no root. Nothing personal is copied: of the kernel command line only the
# split_lock_detect= parameter is kept.
#
#   tests/fixtures/hardware/capture.sh my-cpu-name
set -eu

name=${1:?usage: capture.sh NAME}
out=$(dirname "$0")/$name
mkdir -p "$out"

copy() {
    [ -r "$1" ] || return 0
    mkdir -p "$out/$(dirname "$1")"
    cat "$1" > "$out/$1"
}

copy /proc/cpuinfo
copy /proc/sys/kernel/osrelease
copy /proc/sys/kernel/split_lock_mitigate
mkdir -p "$out/proc"
tr ' ' '\n' < /proc/cmdline | grep '^split_lock_detect=' > "$out/proc/cmdline" || true

for cpu in /sys/devices/system/cpu/cpu[0-9]*; do
    for index in "$cpu"/cache/index*; do
        [ "$(cat "$index/level" 2>/dev/null)" = 3 ] || continue
        copy "$index/level"
        copy "$index/size"
        copy "$index/shared_cpu_list"
    done
    copy "$cpu/cpufreq/scaling_governor"
    copy "$cpu/cpufreq/scaling_available_governors"
done

for file in /sys/bus/platform/drivers/amd_x3d_vcache/*/amd_x3d_mode \
            /sys/bus/acpi/devices/AMDI0101:*/hid \
            /sys/bus/event_source/devices/cpu_core/cpus \
            /sys/bus/event_source/devices/cpu_atom/cpus \
            /sys/bus/event_source/devices/cpu_lowpower/cpus; do
    copy "$file"
done

echo "captured into $out ($(find "$out" -type f | wc -l) files)"
