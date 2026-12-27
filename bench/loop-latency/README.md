# Loop latency

How long Recodeing itself takes in an edit, build and test loop, and which system calls it makes.
The model is a script or a server on this machine and answers at once, so nothing here leaves the
machine or costs money.

| File | What it does |
| --- | --- |
| `loop.py` | Runs whole loops through real `recode` binaries and times them, taking turns between the binaries. With `--trace` it counts system calls with `strace` instead |
| `short.py` | Times one short turn, from start to end, in a small and a large project. On macOS it also counts instructions, which hardly depend on what else runs |
| `growth.py` | Times what Recodeing adds to each model request while one conversation grows to 2.5 MB. A server on this machine plays the model |
| `spawn.c` | Times the native layer's start of one command while the host holds 0 to 2,048 MiB |

```bash
python3 bench/loop-latency/loop.py --program before=/path/to/old/recode --program after=/path/to/new/recode
```

```bash
python3 bench/loop-latency/loop.py --program after=/path/to/recode --trace --files 300
```

```bash
python3 bench/loop-latency/short.py --program before=/path/to/old/recode --program after=/path/to/new/recode
```

```bash
python3 bench/loop-latency/growth.py --program before=/path/to/old/recode --program after=/path/to/new/recode
```

```bash
make -C bench/loop-latency && bench/loop-latency/build/spawn 0 128 512 1024
```

The results and what was changed because of them are in
[docs/LOOP_LATENCY.md](../../docs/LOOP_LATENCY.md).

## Limits

- The build and the test commands do almost nothing, on purpose. In a real loop the compiler and
  the model take most of the time.
- `strace` slows every call it counts, and a command's report of changed files stops scanning after
  80 milliseconds. Trace with `--files 300`, so that both binaries scan the whole project.
- `loop.py --trace` needs Linux and `strace`. The spawn times differ only on Linux: on macOS the
  native layer still uses `fork`.
- Compare binaries built the same way, on a machine that does nothing else.
