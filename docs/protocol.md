# GameCore – socket protocol (version 2)

How a client (the GTK UI, the `gamecore` command line, a script) talks to the running daemon.
It is the interface behind what the [documentation](README.md) describes from the user's side:
the [two layers of configuration](configuration.md#profiles-made-while-the-daemon-runs),
[who may do what](service.md#who-may-do-what) and [the window](window.md).

## Transport

- **Socket:** Unix stream socket `/run/gamecore/gamecore.sock`, mode `0666`, in the directory
  `/run/gamecore` (`0755`, owned by root). The daemon creates it before it reports ready, so a
  client started after `gamecore.service` finds it.
- **Daemon not running:** connecting fails with `ENOENT` (no file) or `ECONNREFUSED` (a file
  left behind by a daemon that died). Both mean "not running"; nothing else has to be checked.
  A client must use its own timeouts (connect and read) and must never block its UI on a call.
- **Who may do what:** the daemon reads the credentials of the connecting process from the
  kernel (`SO_PEERCRED`, `SO_PEERGROUPS`), as they were when it connected.
  - Reading: everyone.
  - Writing (every method marked *write*): uid 0, the user the daemon itself runs as (root
    for the service; whoever started a daemon of their own), and processes that have the
    write group as their primary or among their supplementary groups. The write group is
    `wheel` unless the declarative configuration names another one (`write_group`; the
    Debian package sets `sudo`). Everyone else gets the error `permission_denied`. `hello`
    says whether this connection may write, and the name of the group (`write_group`).
  - A user who was just added to the group has to log in again, as for `sudo`.

## Framing

- UTF-8, **one JSON message per line**, terminated by `\n`. A message never contains a raw
  line break (JSON escapes them). Empty lines are ignored.
- The messages are [JSON-RPC 2.0](https://www.jsonrpc.org/specification): request, response,
  notification. Batches (a JSON array) are not supported.
- A client may send several requests without waiting; the answers come in the order of the
  requests. Notifications (events) may arrive between two answers.

Request – `id` is a number or a string and is echoed; `params` is an object and may be left
out when a method needs none. Unknown keys in `params` are an error (`invalid_params`).
A request without `id` is a JSON-RPC notification: it is carried out and never answered.

```json
{"jsonrpc":"2.0","id":1,"method":"hello"}
```

Answer – exactly one of `result` and `error`:

```json
{"jsonrpc":"2.0","id":1,"result":{"protocol":1}}
{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"only root and members of the group wheel may change profiles","data":{"name":"permission_denied"}}}
```

Event (a notification: no `id`, never answered), only after `subscribe`:

```json
{"jsonrpc":"2.0","method":"event","params":{"event":"game_started","data":{}}}
```

## Errors

`error.code` is stable; `error.data.name` is the same as a word. `error.message` is English
text for people and may change. Further keys in `error.data` are named with the method.

| code | name | meaning |
|---|---|---|
| -32700 | `parse_error` | the line is not JSON; `id` is null; the connection stays open |
| -32600 | `invalid_request` | not a request object (no `method`, a batch, `id` of a wrong type) |
| -32601 | `method_not_found` | unknown method |
| -32602 | `invalid_params` | missing, unknown or wrongly typed parameter |
| -32603 | `internal_error` | the daemon's fault; please report |
| 1 | `permission_denied` | a *write* method from a connection that may only read |
| 2 | `invalid_profile` | the profile or the imported text is not valid; `message` says why, as `gamecore check` does |
| 3 | `invalid_pattern` | a regex pattern is not valid, too long or too large once compiled |
| 4 | `not_found` | the profile, game or process named does not exist |
| 5 | `read_only` | the entry is declarative; it can be overridden, not changed or deleted |
| 6 | `conflict` | `if_revision` does not match: someone else changed the configuration |
| 7 | `storage_failed` | the daemon cannot write its file; nothing was changed |
| 8 | `state_invalid` | the daemon's file on disk is broken; only `profiles.import` with `mode: "replace"` writes |
| 9 | `too_large` | the request line is longer than the limit; the connection is closed |
| 10 | `too_many_connections` | sent once with `id` null right after connecting; the connection is closed |
| 11 | `timeout` | a request line was begun and not finished in time; the connection is closed |
| 12 | `busy` | `overrides.set`: another connection holds an override for that game, or Feral GameMode is in use |
| 13 | `not_written` | `overrides.set`: a setting it names is not written on this machine (missing or without effect); `message` says which and why |

## Limits

The daemon's scan loop never waits for a client. What a client can rely on:

| what | limit | then |
|---|---|---|
| request line | 262144 bytes (256 KiB) including `\n` | `too_large`, closed |
| time from the first byte of a line to its `\n` | 5 s | `timeout`, closed |
| connections in total / per user (root exempt) | 64 / 16 | `too_many_connections`, closed |
| connection without a subscription and without a request | 300 s | closed without a message |
| unsent answers and events of one connection | 4 MiB | closed without a message |
| time spent on requests | about 0.2 s per second, all clients together | answers are delayed, never refused |
| `regex.test`: pattern / compiled / matching | 4096 bytes / 1 MiB / 100 ms | `invalid_pattern` / `invalid_pattern` / `truncated: true` |
| `regex.test`: command line of a process | the first 32 KiB | the rest is not looked at |
| `profiles.import`: regex profiles / compiling their patterns | 500 / 500 ms | `invalid_profile` |

After a connection was closed a client connects again and reads the state anew.

## Versions

`hello` returns `protocol`, a whole number, now `2`. Within one version only things are
added: methods, keys in results, events, error codes. A client must ignore keys and events it
does not know. Anything that would break a client that follows this document raises the number.
0.2.4 keeps the socket protocol (version 2) of 0.1.0 and only adds to it.

### What version 2 changed

The setting `performance` (on or off) became `power_profile` (one of the profiles of
power-profiles-daemon). Nothing else changed; no method, error code or event was renamed.

| where | version 1 | version 2 |
|---|---|---|
| a profile in results (`profiles.list`, `profiles.effective`, `profiles.check`/`set`/`import` answers, `builtin`) | `"performance": true` / `false` | `"power_profile": "performance"` / `"balanced"` / `"power-saver"` / `"keep"`; the key `performance` is never sent |
| a profile in requests (`profiles.check`, `profiles.set`) and TOML text (`profiles.import`) | `performance` (bool) | `power_profile` (string); `performance` is still read: `true` means `"performance"`, `false` means `"keep"`; both keys in one profile are `invalid_profile` |
| `why.fields` (`status`, `profiles.effective`, the game events) | key `performance` | key `power_profile` |
| `hardware.settings.power_profile.profile_key` (and `support` in `status`) | `"performance"` | `"power_profile"` |
| `hardware.settings.power_profile` | – | new key `values`: the profiles this machine offers |
| `status.settings.<name>`, event `setting_changed` | – | new key `skipped`, only present while a wanted value is not offered here; the event is also sent when `skipped` comes or goes |
| `status.settings.power_profile.set` | `"performance"` or null | any of the three profiles or null |
| `status.forced`, `force_settings` | `"performance"` | `"power_profile"` (`"performance"` is still read in the configuration) |
| `profiles.export` | `performance = true` | `power_profile = "performance"` |

### Added within version 2

Only keys were added, so the number stayed:

- `hardware.ananicy` (a running ananicy-cpp: `program`, `pid`, `dir`, `rules`, `broken`,
  `x3d_mode`, and `games`, per game profile its rules name the settings GameCore leaves to it,
  each with why; `sets`, what its rules set on the machine, and `schedulers`, the sched_ext
  schedulers it keeps from being started, each with why), and
  `games[].settings.<name>.ananicy`, the sentence for a setting ananicy-cpp sets for some
  processes of the game ([Next to ananicy-cpp](ananicy.md));
- in `games[].settings`, also `x3d_mode`, `sched_ext` and free settings, each with `skipped`
  only: set in the profile, not applied, with why – what a sched_ext scheduler decides itself,
  a scheduler ananicy-cpp would get in the way of ([What a scheduler decides itself](sched-ext.md#what-a-scheduler-decides-itself));
- the settings `scx_scheduler` and `scx_mode` in every profile, in `builtin`, in
  `profiles.effective` and in `why.fields`;
- the setting `sched_ext` in `status.settings` and `hardware.settings`, with `values`,
  `modes` and `not_installed` in `hardware`;
- `status.settings.<name>.waiting`, also in the event `setting_changed`;
- the setting `inhibit_idle` in every profile, in `builtin`, in `profiles.effective` and in
  `why.fields`, and the setting `idle_inhibitor` in `status.settings` and
  `hardware.settings`;
- the free settings of the table `units` (systemd units, by name) in profiles, in
  `status.settings`, in `free` of `profiles.list`, and `hardware.settings.units`;
- `unavailable` in each entry of `free` of `profiles.list`, and `free` in `hardware`: the
  free settings the service cannot use here, with why. A free setting whose names lead to
  one file is one entry of `status.settings`, by the file's own path;
- the methods `overrides.set` and `overrides.clear` ([Temporary overrides](#temporary-overrides-write)),
  the key `override` of a game in `status.games[]` and the game events, and the error codes
  12 `busy` and 13 `not_written`;
- the methods [`games.seen`](#gamesseen) and [`games.forget`](#gamesforget), the games the
  daemon has seen starting. A daemon from before answers `method_not_found`; and in each
  game of `games.seen`, `ignored` (missing: `false`).

A daemon that knows `inhibit_idle` has it in `builtin`; a client shows the key only there,
as with `scx_scheduler`, because a daemon from before refuses an unknown key.
- the settings `nice`, `cpu_weight`, `io_priority` and `pin_cores` in every profile
  (`pin_cores` only in game profiles), in `builtin`, in `profiles.effective` and in
  `why.fields`; `games[].settings` in `status` and in the game events; `nice`, `cpu_weight`,
  `io_priority` and `pin_cores` in `hardware.settings`, with `values` and `sets` for `pin_cores`, and `cpu.online`.

## Methods for everyone (read)

### `hello`

No parameters. Who the daemon is and what this connection may do.

```json
{"jsonrpc":"2.0","id":1,"method":"hello"}
{"jsonrpc":"2.0","id":1,"result":{
  "protocol": 2,
  "version": "0.2.4",
  "pid": 1234,
  "started": 1764412800,
  "dry_run": false,
  "write": true,
  "write_group": "wheel",
  "revision": 3
}}
```

- `version`: version of the daemon. `started`: unix time it started. `dry_run`: it was started
  with `--dry-run` and changes no setting.
- `write`: may this connection call *write* methods.
- `revision`: counts the configurations the daemon has adopted since it started (1 at start,
  one more with every reload and every change through the socket). See `if_revision`.

### `status`

No parameters. The same object as `gamecore status --json`, except `advice`: the number of
hints there is counted by the command line for the user who runs it (`gamecore advice`). The
daemon runs no advice checks and the socket has no method for them.

```json
{"jsonrpc":"2.0","id":2,"method":"status"}
{"jsonrpc":"2.0","id":2,"result":{
  "games": [
    {
      "key": "wow.exe",
      "name": "World of Warcraft (wow.exe)",
      "pids": [4242, 4250],
      "since": 1764413000,
      "profile": "x3d_mode=cache, performance profile",
      "why": {
        "layers": [{"kind":"general"}, {"kind":"regex","name":"wine-games"}, {"kind":"game","key":"wow.exe"}],
        "fields": {
          "x3d_mode": {"kind":"regex","name":"wine-games"},
          "disable_split_lock": {"kind":"general"},
          "power_profile": {"kind":"builtin"},
          "scx_scheduler": {"kind":"builtin"},
          "scx_mode": {"kind":"builtin"},
          "nice": {"kind":"general"},
          "io_priority": {"kind":"builtin"},
          "pin_cores": {"kind":"game","key":"wow.exe"},
          "start": {"kind":"game","key":"wow.exe"},
          "stop": {"kind":"builtin"}
        }
      },
      "settings": {
        "nice": {"set": "-5", "restore": ["0"], "threads": 64},
        "pin_cores": {"set": "0-7,16-23", "restore": ["0-31"], "threads": 64}
      }
    }
  ],
  "settings": {
    "x3d_mode": {
      "current": "cache", "set": "cache", "restore": "frequency",
      "support": {"state":"applicable","reason":"the kernel driver amd_x3d_vcache offers the switch between cache and frequency mode","hint":null,"profile_key":"x3d_mode","forced":false}
    },
    "split_lock_mitigate": {
      "current": "1", "set": null, "restore": null,
      "support": {"state":"no_effect","reason":"this processor reports bus-lock detection only, for which the kernel warns but never slows a program down","hint":null,"profile_key":"disable_split_lock","forced":false}
    },
    "power_profile": {
      "current": "performance", "set": "performance", "restore": "balanced",
      "support": {"state":"applicable","reason":"power-profiles-daemon is running; its profile is switched","hint":null,"profile_key":"power_profile","forced":false,"values":["performance","balanced","power-saver"]}
    },
    "sched_ext": {
      "current": "none", "set": null, "restore": null,
      "support": {"state":"applicable","reason":"scx_loader is running; it starts the sched_ext scheduler a profile names","hint":null,"profile_key":"scx_scheduler","forced":false,"values":["scx_bpfland","scx_lavd"],"modes":{"scx_bpfland":["auto","gaming","powersave","lowlatency","server"],"scx_lavd":["auto","gaming","powersave","lowlatency","server"]}}
    }
  },
  "forced": [],
  "gamemode": null
}}
```

- `games[].override`: absent, or while a [temporary override](#temporary-overrides-write) holds
  `{"settings":{"x3d_mode":"frequency"},"describe":"x3d_mode=frequency","uid":1000,"since":1764413300,"until":1764413400}`:
  the settings in the form of a profile, the same in words, who set it, unix times it was set
  and it runs out at the latest. `profile` and `why` stay those of the game's profile.
- `games[]`: `key` is the Steam AppId or the lower-case program name; `name` is how the game
  is called in messages; `since` unix time; `profile` the effective settings in words, a
  setting that is not written on this machine marked with why ("(no effect here, not
  written)", "(not available here, not written)", "(not set here: …)"); `why`
  which profiles apply (weakest first) and which of them decided each setting. An entry of
  `why` is a **profile reference** (see [Profiles](#profiles)); `{"kind":"builtin"}` means no
  profile sets the field.
- `settings.<name>`: `current` the value right now (null: this machine does not have the
  setting; the daemon reads the values at most once per second), `set` what GameCore wrote
  (null: no game wants it), `restore` what it returns to, `support` the same object as in
  `hardware`.
- `settings.<name>.skipped`: absent, or `{"value":"power-saver","reason":"…"}` while the
  running games want a value this machine does not offer. Nothing is written then (`set` is
  null); it is a remark, not an error. Today `power_profile`, `sched_ext`, `idle_inhibitor`
  and free settings can have it.
- A **free setting** (`sysfs`, `sysctl`, `units` in a declarative profile) is listed under its
  name – the path of a sysfs file (`"/sys/kernel/mm/transparent_hugepage/enabled"`), the
  dotted name of a sysctl (`"vm.compaction_proactiveness"`) or the name of a systemd unit
  (`"nix-daemon.service"`) – with the same keys and no `support` (null): the hardware
  detection does not judge free settings. A name that begins with `/` or holds a dot is a
  free setting, a unit one that ends in `.service`, `.scope` or `.slice`; the built-in names
  hold neither. Every free setting the
  configuration names is listed, whether a game wants it or not; one whose file is missing
  has `current` null. `skipped` also says why one that is there is not written (it cannot be
  written, it belongs to the service's own network namespace, its file does not offer the
  value). With several games at once the game that started first decides a free setting.
- `games[].settings`: the settings of the game's own threads, by name (`nice`, `io_priority`,
  `pin_cores`), only those the game asks for; absent when it asks for none. `set` is the value
  its threads have from GameCore – for `pin_cores` the CPUs, as the kernel lists them, also
  where the profile says `"cache"` –, null while none is given (a setting without effect here
  is not written and not listed); `restore` the values the threads had before, each once, which
  they go back to; `threads` how many threads of the game (and of what it started) GameCore has
  set; `skipped` as for `settings.<name>`, for example
  `{"value":"cache","reason":"every L3 cache of this processor has the same size, so no core has a larger one"}`.
  `cpu_weight` is set on the game's systemd unit, not on its threads: it has no `threads`, but
  `unit` (`"app-steam@1.scope (user 1000)"` for a unit of that user's systemd) and
  `processes`, how many processes that unit holds – all of them share the weight; its values
  are numbers as text, and `"[not set]"` for a unit without a weight of its own. Of several
  games in one unit the one that started first decides; another's wish is `skipped`.
  The values are those of the profile keys: a nice value as text (`"-5"`), an I/O priority as
  `"best-effort/0"`, `"realtime/4"`, `"idle"` or `"none"` (no priority of its own), CPUs as a
  list (`"0-7,16-23"`). These settings are not in `settings`: every game has its own.
- A **unit**'s values are its state: `"running"`, `"frozen"` or `"stopped"` (not running).
  `set` is what the games want it to be (`"frozen"`, `"stopped"`), also while the unit does
  not run and nothing needs doing; `restore` is `"running"` once GameCore has paused it, so
  that it is continued afterwards, and `"stopped"` while it has not. A unit that starts while
  it is to be paused is paused at the next scan and its `restore` becomes `"running"`.
- `settings.idle_inhibitor`: logind's idle inhibitor of GameCore, `"on"` while GameCore holds
  it, else `"off"`; null where logind does not answer. `skipped` with a reason that begins
  with `no effect here` says that the idle service of the session ignores it.
- `why.fields.free`: per free setting the game gets, the profile that decided it; absent when
  the game gets none. Daemons from before free settings never send it.
- `settings.power_profile.set`: with several games at once the strongest wish wins:
  `"performance"` over `"balanced"` over `"power-saver"`; a game with `"keep"` asks for
  nothing.
- `settings.sched_ext`: the sched_ext scheduler, as scx_loader reports it. A value is
  `"none"` (no sched_ext scheduler runs), a scheduler with its mode, `"scx_lavd/gaming"`, or a
  scheduler someone started with arguments of their own instead of a mode, with those
  arguments as a JSON list: `"scx_bpfland/[\"-m\",\"all\"]"`. Of several games the one that
  started first has its way.
- `settings.<name>.waiting`: absent, or the games whose wish waits for a game that started
  before them, `[{"key":"bpf.exe","name":"bpf.exe","value":"scx_bpfland/auto"}]`. Only
  `sched_ext` has it: the scheduler is not switched under a running game.
- `forced`: the settings named in `force_settings`, by the name profiles use.
- `gamemode`: null, or while Feral GameMode is in use
  `{"users":["alice"],"pids":[900],"clients":1,"since":1764413100,"message":"…","advice":["…"]}`
  (`clients` null: the daemon could not ask). GameCore changes no setting then.

### `hardware`

No parameters. The same object as `gamecore hardware --json`, as the daemon sees the machine
(looked at when it starts and on every reload). `settings.sched_ext` is read again from
scx_loader when it is more than 5 seconds old, here and in `status` (`support`) as well as
for the check of `profiles.check`, `profiles.set` and `profiles.import`: scx_loader can be
restarted with another configuration, or schedulers installed, while the daemon runs.

```json
{"jsonrpc":"2.0","id":3,"method":"hardware"}
{"jsonrpc":"2.0","id":3,"result":{
  "cpu": {
    "vendor": "AuthenticAMD", "model_name": "AMD Ryzen 9 9950X3D 16-Core Processor",
    "family": 26, "model": 68, "logical_cpus": 32, "kernel": "7.3.6",
    "l3_caches": [{"cpus":"0-7,16-23","size_kb":98304}, {"cpus":"8-15,24-31","size_kb":32768}],
    "x3d": "some_cores", "hybrid": null, "split_lock_detect": false, "bus_lock_detect": true,
    "online": "0-31"
  },
  "settings": {
    "x3d_mode": {"state":"applicable","reason":"…","hint":null,"profile_key":"x3d_mode","forced":false},
    "split_lock_mitigate": {"state":"no_effect","reason":"…","hint":null,"profile_key":"disable_split_lock","forced":false},
    "power_profile": {"state":"applicable","reason":"…","hint":null,"profile_key":"power_profile","forced":false,"values":["performance","balanced","power-saver"]},
    "sched_ext": {"state":"applicable","reason":"…","hint":null,"profile_key":"scx_scheduler","forced":false,"values":["scx_bpfland","scx_lavd"],"modes":{"scx_bpfland":["auto","gaming"],"scx_lavd":["auto","gaming","powersave","lowlatency","server"]}},
    "idle_inhibitor": {"state":"applicable","reason":"Noctalia honours logind's idle inhibitor","hint":null,"profile_key":"inhibit_idle","forced":false},
    "units": {"state":"applicable","reason":"systemd can freeze and stop units here (unified cgroup hierarchy, cgroup v2)","hint":null,"profile_key":"units","forced":false},
    "nice": {"state":"applicable","reason":"…","hint":null,"profile_key":"nice","forced":false},
    "io_priority": {"state":"no_effect","reason":"no disk has an I/O scheduler that honours I/O priorities: nvme0n1, nvme1n1 (none)","hint":"…","profile_key":"io_priority","forced":false},
    "pin_cores": {"state":"applicable","reason":"…","hint":null,"profile_key":"pin_cores","forced":false,"values":["cache"],"sets":{"cache":"0-7,16-23"}}
  }
}}
```

- `cpu.online`: the CPUs that are online, as the kernel lists them (empty where that cannot be
  read). `settings.pin_cores.values`: the named choices this machine has (`"cache"` where the
  L3 caches differ in size, `"p-cores"` on a hybrid processor; a CPU list always works), and
  `sets` the CPUs each stands for.
- `cpu.x3d`: `"none"`, `"all_cores"`, `"some_cores"`, `"unknown"`. `cpu.hybrid`: null or
  `{"performance_cpus":"0-15","efficiency_cpus":"16-23","low_power_cpus":null}`.
- `settings.<name>.state`: `"applicable"` (written), `"no_effect"` (there, but changes nothing
  here: not written unless `forced`), `"not_applicable"` (not there). `reason` one sentence,
  `hint` what the user can do or null, `profile_key` the key in a profile that drives the
  setting, `forced` it is listed in `force_settings`.
- `settings.idle_inhibitor`: whether the idle services running in the sessions right now
  honour logind's idle inhibitor (`"no_effect"`: only services that ignore it run; the hint
  says what to do). It is looked at again when a game starts to want it, so this is a picture
  of the moment, not what the daemon decides.
- `settings.units`: whether systemd is there to pause units, and in `reason` whether it can
  freeze them (cgroup v2) or only stop them. It is no knob; each unit is a free setting of
  its own in `status.settings`.
- `free`: the sysfs files and sysctls of the configuration the service cannot use here, by
  name, with why – as `unavailable` in `free` of `profiles.list`. Left out when there is
  none. The daemon asks the service's own view (its namespaces, a write of no bytes for the
  capabilities); `gamecore hardware --json` runs outside the service and goes by how it is
  packaged.
- `settings.power_profile.values`: the values of `power_profile` this machine can set,
  strongest first. With power-profiles-daemon these are the profiles it offers (its property
  `Profiles`), for instance `["balanced","power-saver"]` on a machine without a performance
  profile. Without power-profiles-daemon the CPU governor is switched instead, which can only
  do `["performance"]`. `[]` when the setting is not applicable. `"keep"` is always possible
  and never listed. A profile may still name a value that is missing here: it is accepted
  (one configuration is shared between machines) and skipped on this machine, see
  `status.settings.<name>.skipped`.
- `settings.sched_ext.values`: the schedulers scx_loader can start here: those of its
  property `SupportedSchedulers`, in its order, whose program is installed where scx_loader
  looks for it (the PATH of `scx_loader.service`). `settings.sched_ext.not_installed`: the
  others of that property; they are not offered (with `forced` a profile may still name
  them). `[]` when the setting is not applicable (no sched_ext in the kernel, scx_loader does
  not answer, or none of its schedulers is installed). `"none"` and `"keep"` are always possible
  and never listed. `settings.sched_ext.modes`: per scheduler the modes scx_loader has
  arguments of its own for (`SchedulerModes`, `"auto"` always among them): the modes of that
  scheduler. A profile that asks for another mode gets the scheduler in `"auto"`, which
  `settings.sched_ext.set` then shows (`"scx_pandemonium/auto"`). The other
  settings have neither `values` nor `modes`.

## Profiles

### The two layers

| `source` | file | written by |
|---|---|---|
| `"config"` | `/etc/gamecore/config.toml` | the administrator or the NixOS module; read-only for the daemon |
| `"state"` | `/var/lib/gamecore/profiles.toml` | the daemon only, through the *write* methods |

- A `state` entry **replaces** the `config` entry of the same identity as a whole (it is not
  laid over it field by field). Delete the `state` entry and the `config` entry applies again.
- A `config` entry cannot be changed or deleted here, only overridden – for a game or a regex
  profile for instance by an entry with `ignore: true`.
- Regex profiles of both layers are tried in one order: highest `priority` first; on a tie
  `state` before `config`; within a layer the order of the file. A `config` regex profile
  that is overridden is not tried.
- `force_settings`, `poll_interval`, `grace`, `min_uid`, `detect_steam`, `steam_non_games`
  and `descriptions` exist in `config` only. Free settings (`sysfs`, `sysctl`) in `state` are a choice among what
  `config` offers (see `profiles.list`, `free`). A `state` entry replaces the `config` entry
  of the same identity as a whole, free settings included.

### A profile as JSON

The keys are those of the TOML tables (`config.example.toml`). Three kinds; the first one or
two keys are the **profile reference** that names a profile everywhere in this protocol:

| kind | reference | further keys |
|---|---|---|
| general | `{"kind":"general"}` | settings |
| regex | `{"kind":"regex","name":"wine-games"}` | `pattern` (required), `target` (`"name"` or `"cmdline"`, default `"name"`), `priority` (whole number, default 0), `ignore` (default false), settings |
| game | `{"kind":"game","key":"wow.exe"}` | `name` (display name, optional), `ignore` (default false), settings |

- Settings, each optional: `x3d_mode` (`"cache"`, `"frequency"`, `"keep"`),
  `disable_split_lock` (bool), `power_profile` (`"performance"`, `"balanced"`,
  `"power-saver"`, `"keep"`), `scx_scheduler` (a scheduler name, `"none"`, `"keep"`),
  `scx_mode` (`"auto"`, `"gaming"`, `"powersave"`, `"lowlatency"`, `"server"`),
  `inhibit_idle` (bool, built-in false: logind's idle inhibitor while the game runs),
  `nice` (a
  whole number from -20 to 19, or `"keep"`), `cpu_weight` (a whole number from 1 to
  10000, or `"keep"`), `io_priority` (`"best-effort/LEVEL"`,
  `"realtime/LEVEL"` with LEVEL 0 to 7, `"idle"`, `"keep"`; a class without a level is level
  4 and comes back as `"best-effort/4"`), `pin_cores` (`"cache"`, `"p-cores"`, a CPU list
  such as `"0-7,16-23"`, which comes back as the kernel writes it, or `"keep"`), `start`
  (string), `stop` (string). A setting that is absent or null is inherited from the weaker
  layers (game > regex > general > built-in); `scx_scheduler` and `scx_mode` are inherited
  apart.
- `pin_cores` is taken in a **game profile only**: in a general or a regex profile anything but
  `"keep"` is `invalid_profile`, with the reason in the message. It would pin every game the
  profile covers.
- `scx_scheduler` names the sched_ext scheduler scx_loader starts while the game runs, by the
  name scx_loader gives it (any name of lower-case letters, digits, `_` and `-` is taken; one
  scx_loader does not list is skipped on that machine). `"none"` stops a running scheduler
  for the game, `"keep"` (built-in) leaves it alone. `scx_mode` is the mode it is started
  in; it only matters with a scheduler by name. A request (`profiles.check`, `profiles.set`,
  `profiles.import`) whose profile names a scheduler and a mode scx_loader does not have for
  it here (`settings.sched_ext.modes` of `hardware`) is `invalid_profile`. A mode the
  scheduler is inherited for is taken, and so is anything in the declarative file: there the
  daemon starts the scheduler in `"auto"` and says so.
- `power_profile` names the profile of power-profiles-daemon a game runs with; `"keep"` leaves
  the profile alone. It goes back to what it was before the game, unless someone else changed
  it meanwhile.
- The older key `performance` (bool) is still read in requests and in TOML text: `true` is
  `"performance"`, `false` is `"keep"`. A profile with both keys is `invalid_profile`.
  Results never carry it.
- Free settings: `sysfs` (an object of absolute paths below `/sys`), `sysctl` (an object
  of sysctl names) and `units` (an object of unit names, each `"frozen"` or `"stopped"`),
  each value a string as written or `"keep"`, which leaves an inherited
  value alone; a setting that is absent is inherited. In results each object is present only
  where the profile has an entry. In requests (`profiles.check`, `profiles.set`) and in TOML
  text (`profiles.import`) each entry must be a choice the `config` layer offers: the setting
  must be one a `config` profile names, and its value `"keep"` or one that some `config`
  profile gives this very setting (`profiles.list`, `free`). Anything else is
  `invalid_profile` – a setting `config` does not name also as `"keep"` –, because free
  settings have the daemon write files or stop services as root and these methods are open
  to more users than root. A number is taken as text, as in the file.
- Mind the two meanings of `name`: for a regex profile it is the identity, for a game profile
  the display name; the identity of a game profile is `key` (Steam AppId, or the program name;
  the daemon lower-cases it).
- In results a profile also carries `source`, and `shadowed` (true: a `state` entry of the
  same identity replaces this `config` entry; it is not in effect). A regex profile carries
  `order`: its place in the order of evaluation, counted from 1, null when shadowed. In
  results `target`, `priority` and `ignore` are always present; settings that are not set
  are absent.
- A regex profile taken unchanged from a template of `gamecore template` carries `template`,
  the name of that template (`"wine"`): its name, `pattern`, `target` and `ignore` are those
  of a profile of the template. Priority and settings may differ. Absent for any other regex
  profile. Daemons from before this key send neither it nor `templates` (see
  `profiles.list`); a client cannot tell then.

### `profiles.list`

No parameters. Every profile of both layers.

```json
{"jsonrpc":"2.0","id":4,"method":"profiles.list"}
{"jsonrpc":"2.0","id":4,"result":{
  "revision": 3,
  "version": 1,
  "sources": {
    "config": {"path": "/etc/gamecore/config.toml", "present": true},
    "state": {"path": "/var/lib/gamecore/profiles.toml", "present": true, "error": null}
  },
  "builtin": {"x3d_mode":"cache","disable_split_lock":true,"power_profile":"performance","scx_scheduler":"keep","scx_mode":"auto","inhibit_idle":false,"start":"","stop":""},
  "profiles": [
    {"kind":"general","source":"config","shadowed":false,"x3d_mode":"cache","power_profile":"performance"},
    {"kind":"regex","name":"wine-games","source":"config","shadowed":true,"order":null,
     "pattern":"\\.exe$","target":"name","priority":0,"ignore":false,"template":"wine"},
    {"kind":"regex","name":"launchers","source":"config","shadowed":false,"order":1,
     "pattern":"^(battle\\.net|agent)\\.exe$","target":"name","priority":100,"ignore":true},
    {"kind":"regex","name":"wine-games","source":"state","shadowed":false,"order":2,
     "pattern":"\\.exe$","target":"name","priority":0,"ignore":false,"template":"wine",
     "x3d_mode":"frequency"},
    {"kind":"game","key":"427520","source":"config","shadowed":false,"name":"Factorio","ignore":false,"x3d_mode":"frequency"},
    {"kind":"game","key":"wow.exe","source":"state","shadowed":false,"name":"World of Warcraft","ignore":false,"start":"notify-send hi"}
  ],
  "regex_order": ["launchers", "wine-games"],
  "templates": {"wine": ["wine-steam", "wine-system", "wine-launchers", "wine-launcher-dirs", "wine-games"]},
  "free": {
    "vm.compaction_proactiveness": {
      "kind": "sysctl", "values": ["0", "10"],
      "about": "How eagerly the kernel compacts memory in the background, 0 to 100 (default 20). …",
      "sources": [{"title": "Linux kernel documentation: /proc/sys/vm, compaction_proactiveness",
                   "url": "https://docs.kernel.org/admin-guide/sysctl/vm.html#compaction-proactiveness"}],
      "docs": "https://docs.kernel.org/admin-guide/sysctl/vm.html#compaction-proactiveness",
      "description": "Off while playing"
    }
  }
}}
```

- `version`: the format version of the configuration the daemon writes.
- `sources.state.present`: the file exists. `sources.state.error`: null, or why the layer is
  not in use (the file on disk is broken, or the daemon has no directory to write to). With
  an error the daemon runs on `config` alone.
- `builtin`: what a game gets where no profile sets a field.
- `profiles`: general first, then regex, then game; within a kind `config` before `state`,
  regex profiles in the order of their file, games by key.
- `regex_order`: the names of the regex profiles in effect, in the order they are tried. The
  first one that matches a process applies; the others do not.
- `templates`: the templates this daemon has built in (`gamecore template`), each with the
  names of its regex profiles: `{"wine": ["wine-steam", "wine-system", "wine-launchers",
  "wine-launcher-dirs", "wine-games"]}`. Which of them are in use is said by `template` on
  each regex profile.
- `free`: every free setting a `config` profile names, by name: `kind` (`"sysfs"`,
  `"sysctl"` or `"units"`), `values` (what a `state` profile may set it to besides `"keep"`: every value a
  `config` profile gives it, sorted), `about` (GameCore's own sentence about it, null for one
  it has none for), `sources` (where `about` comes from), `docs` (the section of
  docs.kernel.org about a sysctl, else its page; null for a sysfs file) and `description`
  (the configuration's own words from `[descriptions]`, or null), and `unavailable`: why the
  service cannot use the setting on this machine, whatever the value (`"there is no such
  file here"`, `"not available here: needs CAP_SYS_ADMIN, which the service does not have"`,
  …), or null where it can. Daemons from before free settings do not send `free`, daemons
  from before `unavailable` leave it out.

### `profiles.effective`

What a game gets after merging. Parameters – exactly one of `key` and `pid`:

| key | type | meaning |
|---|---|---|
| `key` | string | a game key. A running game is answered as the daemon applies it. Otherwise the regex profile is chosen as for a program of that name (for an AppId: as for Steam's `reaper` process of that game). |
| `pid` | number | a running process; answered as if it were scanned now |
| `argv` | array of strings | with `key` only: the command line to choose the regex profile by, instead of the name |

```json
{"jsonrpc":"2.0","id":5,"method":"profiles.effective","params":{"key":"wow.exe"}}
{"jsonrpc":"2.0","id":5,"result":{
  "key": "wow.exe",
  "name": "World of Warcraft",
  "recognised": true,
  "ignore": false,
  "running": true,
  "regex": "wine-games",
  "profile": {"x3d_mode":"frequency","disable_split_lock":true,"power_profile":"performance","scx_scheduler":"keep","scx_mode":"auto","inhibit_idle":false,"start":"notify-send hi","stop":""},
  "describe": "x3d_mode=frequency, split-lock mitigation off, performance profile",
  "why": {
    "layers": [{"kind":"general"}, {"kind":"regex","name":"wine-games"}, {"kind":"game","key":"wow.exe"}],
    "fields": {"x3d_mode":{"kind":"regex","name":"wine-games"},"disable_split_lock":{"kind":"builtin"},
               "power_profile":{"kind":"general"},"scx_scheduler":{"kind":"builtin"},"scx_mode":{"kind":"builtin"},
               "inhibit_idle":{"kind":"builtin"},"start":{"kind":"game","key":"wow.exe"},"stop":{"kind":"builtin"}}
  }
}}
```

- `recognised`: the configuration makes this a game candidate (Steam started it, it has a
  game profile, or a regex profile matches). False: the profile is what it would get.
- `ignore`: the configuration says it is no game. `running`: the daemon looks after it now.
- `regex`: the name of the regex profile that applies, or null.
- `profile.sysfs`, `profile.sysctl`, `profile.units`: the free settings the game gets, by name, each with its
  value as a string; absent where it gets none. One a profile keeps (`"keep"`) is not there.
- Errors: `not_found` (no process `pid`, or it belongs to a user this connection may not
  see, see `processes.list`).

## Processes

### Whose processes a connection sees

A connection that may write sees the processes of every regular user (uid ≥ `min_uid`, the
ones the daemon scans). Every other connection sees only the processes of its own user: a
command line can hold what is nobody else's business, and where `/proc` is mounted with
`hidepid` the daemon must not undo that.

### A process as JSON

```json
{"pid": 4242, "uid": 1000, "user": "alice", "name": "wow.exe",
 "cmdline": "C:\\Program Files (x86)\\World of Warcraft\\_retail_\\Wow.exe -launcherlogin",
 "cmdline_truncated": false,
 "game": {"key": "wow.exe", "by": "regex", "regex": "wine-games", "ignored": false,
          "steam_type": null, "title": null, "running": true,
          "layers": [{"kind":"general"}, {"kind":"regex","name":"wine-games"}, {"kind":"game","key":"wow.exe"}]}}
```

- `name`: the program name as profiles see it (lower case; under Wine the `.exe`).
- `cmdline`: the arguments joined by single spaces, as a `"cmdline"` pattern sees them, cut
  after 1024 characters (`cmdline_truncated`). Patterns are always matched against the whole.
- `user`: the user name, or `"uid 1000"` where there is none.
- `game`: null when the process is no game candidate. Otherwise: `key` the game it belongs
  to; `by` what makes it a candidate – `"steam"` (Steam started it), `"profile"` (its name has
  a game profile) or `"regex"` (a regex profile matches); `regex` the name of the regex
  profile that wins for this process, or null; `ignored` it is no game; `steam_type`
  `"Application"` or `"Tool"` when that is why it is no game – Steam itself calls the app so
  (`steam_non_games`, [Steam apps that are no games](games.md#steam-apps-that-are-no-games)) –
  otherwise null; `title` then the app's name from its manifest, where there is one; `running`
  the daemon looks after this game now; `layers` the profiles that apply, weakest first
  (profile references, as `why.layers`). A game profile for the key makes such an app a game.

### `processes.list`

| key | type | default | meaning |
|---|---|---|---|
| `games_only` | bool | false | only processes whose `game` is not null |
| `limit` | number | 500 | at most this many processes (1 to 2000) |

```json
{"jsonrpc":"2.0","id":6,"method":"processes.list","params":{"games_only":true}}
{"jsonrpc":"2.0","id":6,"result":{"processes":[ … ],"total":2,"truncated":false,"age_ms":120}}
```

- `processes`: by pid. `total`: how many there are; `truncated`: not all are in the answer
  (`limit`, or the answer would exceed 1 MiB).
- `age_ms`: how old the list is. The daemon reads `/proc` for requests at most once per second.

### `games.seen`

The games the daemon has seen starting, last started first – what the window offers a profile
for. No parameters; for everyone, like `status`.

```json
{"jsonrpc":"2.0","id":7,"method":"games.seen","params":{}}
{"jsonrpc":"2.0","id":7,"result":{
  "limit": 500,
  "games": [
    {"key": "3493540", "kind": "steam", "name": "Transport Fever 3",
     "by": "steam", "regex": null,
     "first_seen": 1764590400, "last_seen": 1764676800, "starts": 4,
     "uid": 1000, "user": "alice", "has_profile": false, "ignored": false,
     "running": false},
    {"key": "wow.exe", "kind": "program", "name": "World of Warcraft",
     "by": "regex", "regex": "wine-games",
     "first_seen": 1764500000, "last_seen": 1764670000, "starts": 12,
     "uid": 1000, "user": "alice", "has_profile": true, "ignored": false,
     "running": true}
  ]}}
```

- `kind`: `"steam"` (the key is an AppId) or `"program"` (a program name).
- `name`: how the game was shown when it last started – its profile's name, a Steam game's
  title from its app manifest, else `"Steam app <AppId>"` or the program name.
- `by`: what made it a game – `"steam"`, `"profile"` (a game profile names it) or `"regex"`;
  `regex`: the regex profile that won for it, or null.
- `first_seen`, `last_seen`: Unix seconds of the first and the last start; `starts`: how many.
- `uid`, `user`: who started it last (`user` as in [A process as JSON](#a-process-as-json)).
- `has_profile`: a game profile for the key is in effect now, in either layer.
- `ignored`: that game profile says `ignore = true`, so the daemon leaves the game alone from
  its next start on; the entry stays on the list. Added later within version 2: a daemon from
  before sends no `ignored`, which means `false`.
- `running`: the daemon looks after it now.

Only real starts count: a game taken over after a restart of the daemon is not counted again.
What is no game is never listed: an ignored program, an app Steam calls an application or a
tool, Steam's install scripts. The daemon keeps at most `limit` games in
`/var/lib/gamecore/seen.json` (mode `0600`); the one started longest ago goes first. A file it
cannot read is renamed to `seen.json.broken`, and the list starts empty.

### `regex.test`

Try a pattern against the running processes without saving anything: the live preview.

| key | type | default | meaning |
|---|---|---|---|
| `pattern` | string | required | as in a regex profile: case is ignored, not anchored |
| `target` | `"name"` or `"cmdline"` | `"name"` | what the pattern is matched against |
| `limit` | number | 50 | at most this many matches (1 to 500) |

```json
{"jsonrpc":"2.0","id":7,"method":"regex.test","params":{"pattern":"^wow","target":"name"}}
{"jsonrpc":"2.0","id":7,"result":{"matches":[ … ],"total":1,"scanned":212,"truncated":false,"age_ms":300}}
```

- `matches`: processes (the object above) the pattern matches. `game` in them says what the
  configuration in effect makes of the process now – not what a profile with this pattern
  would.
- `scanned`: how many processes were tried. `truncated`: there are more matches than `limit`,
  or matching was stopped after 100 ms.
- Errors: `invalid_pattern` – `message` is what `gamecore check` says for the same mistake
  without the name of a profile (it shows the pattern with a mark at the mistake, over
  several lines). An empty pattern is one too: it would match every program.

## Events

### `subscribe`

| key | type | default | meaning |
|---|---|---|---|
| `events` | array of strings | all | the events wanted; an unknown name is `invalid_params` |

```json
{"jsonrpc":"2.0","id":8,"method":"subscribe","params":{"events":["game_started","game_ended"]}}
{"jsonrpc":"2.0","id":8,"result":{"subscribed":["game_started","game_ended"]}}
```

Calling it again replaces the choice. `unsubscribe` (no parameters, result
`{"subscribed":[]}`) ends it. Events are not kept for a client that is not connected: after
connecting, read the state (`status`, `profiles.list`) and then follow the events.

### The events

```json
{"jsonrpc":"2.0","method":"event","params":{"event":"game_started","data":{"key":"wow.exe","name":"World of Warcraft (wow.exe)","pids":[4242],"since":1764413000,"profile":"x3d_mode=cache","why":{"layers":[],"fields":{}}}}}
```

| `event` | when | `data` |
|---|---|---|
| `game_started` | the daemon begins to look after a game | the game as in `status.games[]` |
| `game_changed` | a running game got another profile through a configuration change, or a temporary override of it came, changed or ended | the game as in `status.games[]` |
| `game_ended` | the daemon stops looking after a game | `{"key","name","reason"}`; `reason` is `"ended"` (its processes are gone; the stop command ran) or `"configuration"` (the new configuration no longer counts it as a game; no stop command) |
| `setting_changed` | the daemon wrote or restored a setting, or no longer holds it; or a wanted value is passed over because the machine does not offer it, or no longer is; or the list of waiting wishes changed | `{"name","set","restore"}` as in `status.settings` (`set` null: GameCore holds it no longer); `skipped` and `waiting` as in `status.settings` are added while there is one |
| `gamemode_changed` | Feral GameMode came into use or went out of use, or what `status.gamemode` says changed (another number of registered games) | `{"gamemode": …}` as `status.gamemode` (null: out of use) |
| `config_changed` | the daemon adopted a configuration | `{"revision": 4, "cause": "reload"}`; `cause` is `"reload"` (SIGHUP, `systemctl reload`) or `"socket"` (a *write* method) |

After `config_changed` read `profiles.list` again, and `hardware` too: a reload looks at the
machine again. The settings follow a configuration change with the scan right after it; their
`setting_changed` events come after `config_changed`. Events are sent after each scan, in
this order: `config_changed`, the game events, `setting_changed`, `gamemode_changed`.

When the daemon stops or is restarted every connection is closed, without an event. A client
that follows events treats the end of the connection as "state unknown": it connects again
(the new daemon counts its `revision` from 1) and reads `status` and `profiles.list` anew.

## Methods that change something (*write*)

All of them except [`games.forget`](#gamesforget) and the [temporary overrides](#temporary-overrides-write) change the `state` layer only, write `/var/lib/gamecore/profiles.toml` atomically
and take effect at once, as a reload does: a running game stays active and gets
its new profile, only settings that differ are written, no start or stop command runs for the
change. A running program that becomes a game through the change counts as newly started; one
that is no game any more is dropped without its stop command.

Every *write* method on profiles takes the optional parameter `if_revision` (number): the call fails with
`conflict` unless the daemon's `revision` is that number. Every result carries the new
`revision`. A call that fails changes nothing.

### `profiles.check` (read – for everyone)

What `profiles.set` would do, without saving. Same parameters as `profiles.set`
(`if_revision` is accepted and not looked at), same result without `revision` and with
`affected`; same errors except `permission_denied`, `conflict`, `storage_failed` and
`state_invalid`.

```json
{"jsonrpc":"2.0","id":9,"method":"profiles.check","params":{"profile":{"kind":"game","key":"Wow.exe","x3d_mode":"keep"}}}
{"jsonrpc":"2.0","id":9,"result":{
  "profile": {"kind":"game","key":"wow.exe","source":"state","shadowed":false,"ignore":false,"x3d_mode":"keep"},
  "created": true,
  "overrides": false,
  "regex_order": ["launchers", "wine-games"],
  "affected": [{"key":"wow.exe","name":"World of Warcraft (wow.exe)","before":"x3d_mode=cache, performance profile","after":"performance profile"}]
}}
```

- `profile`: the entry as it would be stored (key lower-cased, defaults filled in).
- `created`: there is no `state` entry of that identity yet. `overrides`: a `config` entry of
  the same identity exists and is replaced by this one.
- `regex_order`: the order of evaluation after the change.
- `affected`: the running games whose effective profile would change, with the profile in
  words before and after (`after` is `"no game any more"` for one that would be dropped).

### `profiles.set`

Create or replace one `state` entry.

| key | type | meaning |
|---|---|---|
| `profile` | object, required | a profile as JSON (kind, identity, further keys). `source`, `shadowed` and `order` are ignored, so an entry from `profiles.list` can be sent back. Any other unknown key is `invalid_profile`. |
| `replaces` | profile reference | a `state` entry of the same kind that this one takes the place of: rename a regex profile, change the key of a game. It keeps the place in the file. |
| `if_revision` | number | see above |

```json
{"jsonrpc":"2.0","id":10,"method":"profiles.set","params":{"profile":{"kind":"regex","name":"wine-games","pattern":"\\.exe$","priority":0,"x3d_mode":"frequency"},"if_revision":3}}
{"jsonrpc":"2.0","id":10,"result":{
  "profile": {"kind":"regex","name":"wine-games","source":"state","shadowed":false,"order":2,"pattern":"\\.exe$","target":"name","priority":0,"ignore":false,"x3d_mode":"frequency"},
  "created": true,
  "overrides": true,
  "regex_order": ["launchers", "wine-games"],
  "revision": 4
}}
```

- A new regex profile goes to the end of the file; one that exists keeps its place.
- A general profile sent with no setting is a profile that sets nothing: it still replaces
  the `config` one, so the built-in values apply.
- `replaces` of another kind than `profile` is `invalid_params`. Renaming onto a name or key
  that another `state` entry already has is `invalid_profile`: nothing is merged or lost.
- Errors: `invalid_profile`, `invalid_pattern`, `not_found` (`replaces` names no `state`
  entry), `conflict`, `permission_denied`, `storage_failed`, `state_invalid`. Who is asking
  is checked first: a connection that may only read gets `permission_denied` whatever else
  is wrong with the request.

### `profiles.delete`

Remove one `state` entry. Parameters: `profile` (a profile reference, required), `if_revision`.

```json
{"jsonrpc":"2.0","id":11,"method":"profiles.delete","params":{"profile":{"kind":"regex","name":"wine-games"}}}
{"jsonrpc":"2.0","id":11,"result":{"uncovered": true, "regex_order": ["launchers", "wine-games"], "revision": 5}}
```

- `uncovered`: a `config` entry of the same identity applies again.
- Errors: `read_only` (the profile exists in `config` only), `not_found` (it exists in
  neither layer), `conflict`, `permission_denied`, `storage_failed`, `state_invalid`.

### `profiles.export` (read – for everyone)

Profiles as TOML text in the format of the configuration file.

| key | type | default | meaning |
|---|---|---|---|
| `source` | `"state"`, `"config"`, `"effective"` | `"state"` | one layer, or what is in effect after `state` replaced `config` |
| `profiles` | array of profile references | all | only these; one that does not exist is `not_found` |

```json
{"jsonrpc":"2.0","id":12,"method":"profiles.export","params":{"source":"effective"}}
{"jsonrpc":"2.0","id":12,"result":{"format":"toml","version":1,"count":3,"text":"version = 1\n\n[[regex]]\nname = \"wine-games\"\n…"}}
```

The text holds `version`, `[default]`, `[[regex]]` and `[games.*]` only – no `force_settings`
or other top-level keys. Free settings are written; `profiles.import` takes them where the
`config` layer of the receiving daemon offers the same. Regex profiles are in the order they
are tried.

### `profiles.import`

Take profiles from TOML text into the `state` layer, all or nothing.

| key | type | default | meaning |
|---|---|---|---|
| `text` | string, required | | TOML in the format of the configuration file, any version the daemon can migrate |
| `mode` | `"merge"` or `"replace"` | `"merge"` | `merge`: each imported entry is set, other `state` entries stay. `replace`: the `state` layer becomes exactly the imported profiles. |
| `dry_run` | bool | false | check and report only; then everyone may call it |
| `if_revision` | number | | see above |

```json
{"jsonrpc":"2.0","id":13,"method":"profiles.import","params":{"text":"[games.427520]\nname = \"Factorio\"\n","mode":"merge","dry_run":true}}
{"jsonrpc":"2.0","id":13,"result":{
  "added": [{"kind":"game","key":"427520"}],
  "replaced": [],
  "removed": [],
  "ignored": [],
  "regex_order": ["launchers", "wine-games"],
  "revision": 5
}}
```

- `added` / `replaced`: imported entries that were new in `state` / took the place of a
  `state` entry. `removed`: `state` entries dropped by `mode: "replace"`.
- `ignored`: top-level keys of the text that are not profiles (`poll_interval`,
  `force_settings` …); they stay declarative and are not imported.
- With `dry_run` nothing is saved and `revision` is the current one.
- `mode: "replace"` also works while the file on disk is broken (`state_invalid`): it is the
  way out of that without root.
- Errors: `invalid_profile` (the text is not valid, an invalid pattern included; `message`
  names line and key; a free setting that is no choice of `config`, also with `dry_run`),
  `conflict`,
  `permission_denied`, `storage_failed`.
- A request without `dry_run` from a connection that may only read is `permission_denied`.

### `games.forget`

Take games off the list of [`games.seen`](#gamesseen). A game comes back with its next start.

| key | type | default | meaning |
|---|---|---|---|
| `keys` | array of strings | required | game keys (AppIds or program names; case is ignored), 1 to 500 |

```json
{"jsonrpc":"2.0","id":14,"method":"games.forget","params":{"keys":["3493540","nothing.exe"]}}
{"jsonrpc":"2.0","id":14,"result":{"forgotten":["3493540"]}}
```

- `forgotten`: the keys that were on the list, in the order asked; one that was not is left out.
- Errors: `invalid_params` (`keys` missing, empty, too long, or not all non-empty strings),
  `permission_denied` (the connection may only read).

## Temporary overrides (*write*)

New in 0.1.0-beta.2. A daemon built without the Cargo feature `measure` (it is on by default;
`--no-default-features` leaves it out) answers both methods with `method_not_found` and never
sends `games[].override`; the protocol is version 2 either way.

Settings laid over the profile of a running game for a while, for `gamecore measure` (the
A/B measurement): it switches a setting through the daemon instead of writing it behind the
daemon's back. Nothing of it is saved; the configuration, its `revision` and
`/var/lib/gamecore/profiles.toml` stay as they are, and no start or stop command runs.

- An override has the last word on the settings it names, over the game's own profile and
  over every other running game: each gets the value the game's profile would give it with the
  override on top, or none (`"keep"`, `disable_split_lock: false`) – then the setting goes back
  to the value it had before the games, as when no game wants it. Settings it does not name
  follow the profiles as before.
- It **ends** when the connection that set it closes (the client is done, interrupted with
  Ctrl+C or killed), when it is cleared, when its time runs out, when the game ends, and with the
  daemon: it lives in memory only, so a restarted daemon knows of none. Then the profiles apply
  again with the next scan.
- One override per game. The connection that set it may replace it at any time (switching
  between A and B); another connection gets `busy` until it ends. While Feral GameMode is in
  use every `overrides.set` is `busy`: GameCore changes no setting then.
- Like the profiles of the second layer, an override chooses free settings only among the
  values the declarative file gives that setting somewhere (`invalid_profile` otherwise).

### `overrides.set`

| key | type | default | meaning |
|---|---|---|---|
| `game` | string, required | | the key of a running game, as in `status.games[].key` (case does not matter) |
| `settings` | object, required | | the settings of a profile in its JSON form: `x3d_mode`, `disable_split_lock`, `power_profile`, `scx_scheduler`, `scx_mode`, `sysfs`, `sysctl`; at least one; `start`, `stop`, `name`, `ignore` are `invalid_profile` |
| `ttl` | number | 300 | seconds it holds at most, 1 to 3600; every call starts the time anew |

```json
{"jsonrpc":"2.0","id":14,"method":"overrides.set","params":{"game":"wow.exe","settings":{"x3d_mode":"frequency"},"ttl":120}}
{"jsonrpc":"2.0","id":14,"result":{
  "game": "wow.exe",
  "name": "World of Warcraft (wow.exe)",
  "settings": {"x3d_mode": "frequency"},
  "wants": {"x3d_mode": "frequency"},
  "until": 1764413420
}}
```

- `wants`: per setting the override names (by the name of `status.settings`), the value it is
  to have now; null: none, it goes back. The daemon writes it with the scan that follows at
  once; a client that needs it in place waits until `status.settings.<name>.current` says so
  (and looks at `skipped`, for a value the machine does not offer).
- Errors: `permission_denied` (checked first), `invalid_params`, `invalid_profile`,
  `not_found` (no running game has the key), `busy`, `not_written`.

### `overrides.clear`

| key | type | default | meaning |
|---|---|---|---|
| `game` | string | | end the override of this game, whoever set it; without it, the overrides of this connection |

```json
{"jsonrpc":"2.0","id":15,"method":"overrides.clear","params":{}}
{"jsonrpc":"2.0","id":15,"result":{"cleared":["wow.exe"]}}
```

`cleared` may be empty. Errors: `permission_denied`, `invalid_params`.

## Trying it by hand

```
gamecore call hello
gamecore call profiles.effective '{"key":"wow.exe"}'
gamecore call profiles.set '{"profile":{"kind":"game","key":"wow.exe","x3d_mode":"keep"}}'
gamecore call --follow subscribe
```

`gamecore call METHOD [PARAMS]` sends one request and prints `result` as JSON; an error goes
to stderr with exit status 1 (2 when the daemon is not running). `--follow` keeps the
connection open and prints every event as one line. `--socket PATH` names another socket.

A daemon for development that needs no root and touches nothing:

```
STATE_DIRECTORY=/tmp/gc gamecore run --dry-run --socket /tmp/gc/gamecore.sock
gamecore call --socket /tmp/gc/gamecore.sock profiles.list
```

Without a line-based tool at hand, any program that speaks Unix sockets does:
`printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"status"}' | socat - UNIX-CONNECT:/run/gamecore/gamecore.sock`
