# The sched_ext scheduler

sched_ext lets a scheduler written as a BPF program replace the kernel's own CPU scheduler
while it runs. A profile can name one of the scx schedulers for its game: `scx_scheduler` and
`scx_mode`. New in 0.1.0-alpha.2 and tried only briefly on real hardware (see the status table
in the [README](../README.md#status-beta)).

```toml
[games."cyberpunk2077.exe"]
scx_scheduler = "scx_lavd"   # a name scx_loader lists, "none" or "keep"
scx_mode = "gaming"          # auto, gaming, powersave, lowlatency or server; auto if missing

[games."factorio.exe"]
scx_scheduler = "none"       # no sched_ext scheduler while it runs: the kernel's own
```

`"keep"` is the built-in value: without a profile that names a scheduler, GameCore leaves
sched_ext alone.

GameCore does not run the scheduler itself: scx_loader does, and GameCore asks it on the
system bus to switch (`SwitchScheduler`) and, at the end, to switch back or to stop
(`StopScheduler`). What ran before the game comes back as it was – the same scheduler in the
same mode, or with the arguments it had been started with, or none. A scheduler switched by
hand while the game runs (`scxctl switch …`) stays.

`scx_scheduler` and `scx_mode` are inherited apart: a game profile can change only the mode of
the scheduler `[default]` names. A mode only matters together with a scheduler by name.

Of several games that run at once, the one that started first keeps its scheduler.
Switching the scheduler holds every running game up for a moment, so a later game that wants
another one waits until the first has ended; `gamecore status`, the window and the log say
which game waits for what:

```
Settings:
  sched_ext              scx_lavd/gaming (will return to none)
                         waiting: Game B (b.exe) wants scx_bpfland/auto, set once the game that started first ends
```

## Modes

The modes of a scheduler are the ones scx_loader has arguments of its own for (its method
`SchedulerModes`, by default or from `/etc/scx_loader.toml`), and `auto`. Many schedulers have
none but `auto` (`scx_rusty`, `scx_pandemonium` …). Asked for another mode – set in the
profile or inherited from `[default]` – scx_loader would start the scheduler as in `auto` yet
report the mode asked for; GameCore starts it in `auto` instead, so the status shows what runs
(`scx_pandemonium/auto`), and the game's line in the log says why. What ran before the game
still comes back as it was.

The declarative file may name such a mode – one file serves several machines – and
`gamecore check` notes it. The window offers only the modes of the scheduler chosen and greys
the row out for one without modes; the socket saves a mode together with a scheduler only
where scx_loader has it.

None of this is built into GameCore or kept from its start. Before it switches for a game the
daemon asks scx_loader again whether the scheduler is offered and which modes it has, and the
window gets the offer read again once it is more than 5 seconds old. So a restarted
scx_loader with another configuration, or a scheduler installed later, counts without a
restart of GameCore. While a game runs a changed offer switches nothing; the next game start
goes by it.

## What it needs

- **A kernel with sched_ext:** Linux 6.12 or later, built with `CONFIG_SCHED_CLASS_EXT`.
- **scx_loader**, the service that starts and stops the scx schedulers – the one `scxctl`
  talks to – and the schedulers themselves. On NixOS scx_loader comes with
  `services.scx-loader.enable = true;`; give the module at least one value, such as
  `services.scx-loader.config.default_mode = "Auto";` – without any it writes an empty
  `/etc/scx_loader.toml`, which scx_loader (1.1.3) refuses to start with.

Without sched_ext or without scx_loader the setting is not applicable, with the reason.
`gamecore hardware` shows it as `sched_ext`:

```
  sched_ext              applicable      scx_loader is running; it starts the sched_ext scheduler a profile names
                                         -> offers: scx_beerland, scx_bpfland, scx_cosmos, scx_lavd, scx_rusty, …
                                         -> modes with arguments of their own: scx_bpfland: gaming, powersave, lowlatency, server; scx_lavd: gaming, powersave, lowlatency, server; …
```

GameCore has no list of schedulers of its own: they are the ones scx_loader names (its
property `SupportedSchedulers`) whose program is installed where scx_loader looks for it.
scx_loader starts a scheduler by name, so through the PATH of its unit `scx_loader.service`
(on NixOS the packages of `services.scx-loader.schedsPackages`), which GameCore reads from
systemd. `gamecore hardware` lists them (`-> offers: …`), the ones scx_loader names but cannot
find (`-> not installed, not offered: …`), and the modes scx_loader has arguments of its own
for, per scheduler (`-> modes with arguments of their own: …`); those and `auto` are the
modes of that scheduler ([Modes](#modes)).

A scheduler that is not offered is passed over with a remark (`scx_rusty is not installed`),
like a power profile the machine lacks. Should the detection be wrong – scx_loader started some
other way, with another PATH – `force_settings = ["scx_scheduler"]` hands a scheduler
scx_loader names to it even where its program is not found
([Forcing a setting](hardware.md#forcing-a-setting)).

The service needs no rights of its own for this: scx_loader loads the scheduler, GameCore only
asks it on the system bus ([What the service is allowed to do](service.md#what-the-service-is-allowed-to-do)).
The rules of the detection and their sources are in
[docs/hardware.md](hardware.md#sched_ext-scheduler).
