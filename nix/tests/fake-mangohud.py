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
#   fake-mangohud FOLDER PROGRAM [SECONDS]

import os
import random
import re
import sys
import time

THP = "/sys/kernel/mm/transparent_hugepage/enabled"
MS = {"always": 4.0, "never": 5.0}


def thp() -> str:
    with open(THP) as file:
        marked = re.search(r"\[(\w+)\]", file.read())
    return marked.group(1) if marked else "?"


def main() -> None:
    folder, program = sys.argv[1], sys.argv[2]
    seconds = float(sys.argv[3]) if len(sys.argv) > 3 else 3600.0
    stamp = time.strftime("%Y-%m-%d_%H-%M-%S", time.localtime())
    path = os.path.join(folder, f"{program}_{stamp}.csv")
    random.seed(28)
    with open(path, "w") as out:
        out.write("os,cpu,gpu,ram,kernel,driver,cpuscheduler\n")
        out.write("NixOS,QEMU Virtual CPU,llvmpipe (LLVM, 256 bits),1024000,6.12,,performance\n")
        out.write(
            "fps,frametime,cpu_load,cpu_power,gpu_load,cpu_temp,gpu_temp,gpu_core_clock,"
            "gpu_mem_clock,gpu_vram_used,gpu_power,ram_used,swap_used,process_rss,cpu_mhz,"
            "elapsed\n"
        )
        out.flush()
        start = time.monotonic_ns()
        value, checked = thp(), 0.0
        while time.monotonic_ns() - start < seconds * 1e9:
            now = time.monotonic()
            if now - checked > 0.05:
                value, checked = thp(), now
            frametime = MS.get(value, 6.0) * random.uniform(0.95, 1.05)
            time.sleep(frametime / 1000.0)
            elapsed = time.monotonic_ns() - start
            fps = 1000.0 / frametime
            out.write(f"{fps:.6g},{frametime:.6g},10,0,50,60,50,1500,1000,2.5,100,4.1,0,1.2,3000,{elapsed}\n")
            out.flush()


main()
