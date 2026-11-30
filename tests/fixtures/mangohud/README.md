# MangoHud logs

Real logs, written by MangoHud 0.8.4 (nixpkgs `mangohud-0.8.4`) on 2026-11-30 around
`vkcube` from vulkan-tools 1.4.363, rendered by Mesa's lavapipe (llvmpipe, a CPU renderer)
into a headless Weston 16 compositor. MangoHud was started through its `mangohud` wrapper with
`MANGOHUD_CONFIG="autostart_log=1,log_duration=3,output_folder=…"` and the options below.
The tests of `src/measure.rs` read them as `gamecore measure` reads a game's log.

| file | options | what it shows |
|---|---|---|
| `vkcube_2026-11-30_08-43-42.csv` | none further (FIFO present mode) | the plain format: system info, header, one line per frame; headless Weston lets few frames through, some of them 2.66 s long |
| `vkcube_2026-11-30_08-43-42_summary.csv` | | the summary MangoHud writes when logging stops; not a frame log |
| `vkcube-versioned_2026-11-30_08-43-52.csv` | `log_versioning` | the version lines and the two separator lines before the header |
| `vkcube-interval_2026-11-30_08-44-02.csv` | `log_interval=100` | one line per 100 ms, the frame time of the last frame repeated: samples, not every frame |
| `vkcube-immediate_2026-11-30_08-44-39.csv` | `vkcube --present_mode 0` (immediate) | about 2400 frames a second; cut after its first 1200 frames to keep the file small |

The system information line names the machine the logs were made on (NixOS, the processor,
the memory size, the kernel); note that its GPU field holds a comma of its own, unquoted.
