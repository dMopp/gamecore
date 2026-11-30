# A stand-in for MangoHud's logging in the measure test: it writes a log in the format of
# MangoHud 0.8.4 (src/logging.cpp; tests/fixtures/mangohud holds real ones) while a sham game
# "renders". How long a frame takes depends on what transparent huge pages are set to at that
# moment, so that the setting gamecore measure switches makes a difference it can find:
#
#   always   4.0 ms per frame
#   never    5.0 ms per frame
#   other    6.0 ms
#
# each with a wobble of +-5 %. One line per frame, flushed as MangoHud flushes it.
#
# With RATE, the game is held at RATE frames per second whatever the setting, as a frame-rate
# limit or V-Sync holds it: one frame a little early, the next as much late.
#
# With CONTROL, it listens on the abstract socket CONTROL as MangoHud 0.8.4 does with
# control=… (src/control.cpp): it greets the client, and logs only between ":logging=1;" and
# ":logging=0;", after which it ends. With "!CONTROL" it only listens, with a queue of one, and
# never takes a connection – as when another Vulkan instance of the game holds the name – and
# logs at once.
#
# With WATCH, it watches that file of settings as MangoHud does (src/notify.cpp: inotify,
# IN_MODIFY | IN_DELETE_SELF, 100 ms, reload): a reload stops a running log, and with
# autostart_log above 0 in the file a new log starts (src/overlay_params.cpp, src/overlay.cpp).
# It says so on stdout. "?WATCH": nothing logs before such a reload; plain WATCH: the log was
# started by hand already.
#
#   fake-mangohud FOLDER PROGRAM [SECONDS] [RATE] [CONTROL] [WATCH]

import ctypes
import os
import random
import re
import socket
import struct
import sys
import threading
import time

THP = "/sys/kernel/mm/transparent_hugepage/enabled"
MS = {"always": 4.0, "never": 5.0}
IN_MODIFY, IN_DELETE_SELF = 0x2, 0x400


def thp() -> str:
    with open(THP) as file:
        marked = re.search(r"\[(\w+)\]", file.read())
    return marked.group(1) if marked else "?"


class Log:
    """MangoHud's logger: a new file for every start, as src/logging.cpp names them."""

    def __init__(self, folder: str, program: str) -> None:
        self.folder, self.program = folder, program
        self.out = None
        self.start = 0
        self.lock = threading.Lock()

    def begin(self) -> None:
        with self.lock:
            if self.out is not None:
                return
            stamp = time.strftime("%Y-%m-%d_%H-%M-%S", time.localtime())
            self.out = open(os.path.join(self.folder, f"{self.program}_{stamp}.csv"), "w")
            self.out.write("os,cpu,gpu,ram,kernel,driver,cpuscheduler\n")
            self.out.write("NixOS,QEMU Virtual CPU,llvmpipe (LLVM, 256 bits),1024000,6.12,,performance\n")
            self.out.write(
                "fps,frametime,cpu_load,cpu_power,gpu_load,cpu_temp,gpu_temp,gpu_core_clock,"
                "gpu_mem_clock,gpu_vram_used,gpu_power,ram_used,swap_used,process_rss,cpu_mhz,"
                "elapsed\n"
            )
            self.out.flush()
            self.start = time.monotonic_ns()

    def end(self) -> bool:
        with self.lock:
            if self.out is None:
                return False
            self.out.close()
            self.out = None
            return True

    def frame(self, frametime: float) -> None:
        with self.lock:
            if self.out is None:
                return
            elapsed = time.monotonic_ns() - self.start
            fps = 1000.0 / frametime
            self.out.write(f"{fps:.6g},{frametime:.6g},10,0,50,60,50,1500,1000,2.5,100,4.1,0,1.2,3000,{elapsed}\n")
            self.out.flush()


def control(name: str, log: Log, stopped: threading.Event) -> None:
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind("\0" + name)
    server.listen(1)
    while not stopped.is_set():
        client, _ = server.accept()
        client.sendall(
            b":MangoHudControlVersion=1;:DeviceName=llvmpipe;:MangoHudVersion=MangoHud 0.8.4;"
        )
        data = b""
        while True:
            chunk = client.recv(4096)
            if not chunk:
                break
            data += chunk
            for command in re.findall(rb":logging=(\d);", data):
                if command == b"1":
                    log.begin()
                else:
                    log.end()
                    stopped.set()
            data = data[data.rfind(b";") + 1 :]
        client.close()


def autostart(path: str) -> bool:
    try:
        with open(path) as file:
            text = file.read()
    except OSError:
        return False
    for line in text.splitlines():
        line = line.split("#")[0]
        key, _, value = line.partition("=")
        if key.strip() == "autostart_log":
            try:
                return int(value.strip() or "1") > 0
            except ValueError:
                return True
    return False


def watch(path: str, log: Log) -> None:
    libc = ctypes.CDLL(None, use_errno=True)
    fd = libc.inotify_init1(0)
    wd = libc.inotify_add_watch(fd, path.encode(), IN_MODIFY | IN_DELETE_SELF)
    assert fd >= 0 and wd >= 0, ctypes.get_errno()
    while True:
        data = os.read(fd, 4096)
        at = 0
        while at < len(data):
            _, mask, _, length = struct.unpack_from("iIII", data, at)
            at += 16 + length
            if mask & (IN_MODIFY | IN_DELETE_SELF):
                time.sleep(0.1)
                if log.end():
                    print("reload: log stopped", flush=True)
                if autostart(path):
                    log.begin()
                    print("reload: log started", flush=True)
                if mask & IN_DELETE_SELF:
                    wd = libc.inotify_add_watch(fd, path.encode(), IN_MODIFY | IN_DELETE_SELF)


def main() -> None:
    folder, program = sys.argv[1], sys.argv[2]
    seconds = float(sys.argv[3]) if len(sys.argv) > 3 else 3600.0
    rate = float(sys.argv[4]) if len(sys.argv) > 4 else 0.0
    named = sys.argv[5] if len(sys.argv) > 5 else ""
    watched = sys.argv[6] if len(sys.argv) > 6 else ""
    log = Log(folder, program)
    stopped = threading.Event()
    frame = 0
    random.seed(28)
    if named.startswith("!"):
        silent = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        silent.bind("\0" + named[1:])
        silent.listen(1)
    elif named:
        threading.Thread(target=control, args=(named, log, stopped), daemon=True).start()
    if watched:
        path = watched.lstrip("?")
        threading.Thread(target=watch, args=(path, log), daemon=True).start()
    # logging from the start, unless something has to start it
    if not (named and not named.startswith("!")) and not watched.startswith("?"):
        log.begin()
    begun = time.monotonic_ns()
    value, checked = thp(), 0.0
    while time.monotonic_ns() - begun < seconds * 1e9 and not stopped.is_set():
        now = time.monotonic()
        if now - checked > 0.05:
            value, checked = thp(), now
        if rate > 0:
            if frame % 2 == 0:
                jitter = random.uniform(0.0, 1.0)
            held = 1000.0 / rate
            frametime = held - jitter if frame % 2 == 0 else held + jitter
            frame += 1
        else:
            frametime = MS.get(value, 6.0) * random.uniform(0.95, 1.05)
        time.sleep(frametime / 1000.0)
        log.frame(frametime)
    log.end()


main()
