---
name: Hardware report
about: GameCore gets your CPU wrong - or right, on a processor it was never tried on
---

**Processor and kernel**

**Is the detection right?** What does GameCore say, and what is true?

<details><summary><code>gamecore hardware</code></summary>

```
```

</details>

**The files the detection reads**

Run `tests/fixtures/hardware/capture.sh my-cpu` from a checkout and attach the directory
`tests/fixtures/hardware/my-cpu` as an archive. It needs no root and copies only the CPU
description, the kernel release, L3 cache sizes, the CPU governor and, of the kernel command
line, a `split_lock_detect=` parameter.

**Did a setting have an effect?** If you could measure or observe one (`x3d_mode`,
`disable_split_lock`, the power profile), say how.
