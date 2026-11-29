# Hardware fixtures

Each directory is a small excerpt of `/sys` and `/proc` of one machine: exactly the files
GameCore's hardware detection (`src/hardware.rs`) reads. The tests run against them, and so can
you:

```
gamecore hardware --root tests/fixtures/hardware/intel-hybrid
```

| Directory | What | Origin |
|---|---|---|
| `9950x3d` | AMD Ryzen 9 9950X3D, two CCDs, driver `amd_x3d_vcache` loaded, kernel 7.3 | captured from a real machine with `capture.sh` |
| `9800x3d-one-ccd` | AMD Ryzen 7 9800X3D, one CCD | hand-made |
| `7950x3d-no-driver` | AMD Ryzen 9 7950X3D on kernel 6.12, which has no `amd_x3d_vcache` driver | hand-made |
| `intel-hybrid` | Intel Core i7-12700K, 8 P-cores with HT and 4 E-cores | hand-made |
| `plain` | AMD Ryzen 5 5600X, nothing special | hand-made |

The hand-made trees follow the kernel documentation and the layout of the captured one; nobody
has checked them against the real processors. If you own one of them, or any CPU GameCore gets
wrong, run

```
tests/fixtures/hardware/capture.sh my-cpu
```

and send the resulting directory. It needs no root and copies nothing personal: CPU
description, kernel release, L3 cache sizes, CPU governor, and of the kernel command line only
a `split_lock_detect=` parameter.
