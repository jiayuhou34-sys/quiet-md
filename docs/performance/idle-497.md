# Desktop CPU and memory evaluation for #497

The original report describes activity at idle without naming a platform, library size or CPU reading. This investigation measures the v0.2.0 release and compares an optimization with its own parent, `aa6a182c`. All runs use disposable local libraries on an Apple M5 Pro with 48 GiB of memory, macOS 27.2.1 and APFS.

## Test plan

| Workload | What to measure |
|---|---|
| One short Markdown note, visible then hidden | Steady process CPU and physical footprint after launch. Record the window's activation state. |
| 2,001 and 15,001 short notes in nested folders | Window startup, idle cost as the library grows, and time spent in the filesystem poll. |
| Main window plus an external Markdown window on the 15,001-note library | Additional idle CPU and physical footprint per process with both windows visible and with both hidden. |
| Long Markdown, a single photo, the bundled board and the bundled SQLite reading list | Content-dependent CPU, physical footprint and launch time. |
| Ten external notes added at one-second intervals | CPU and peak footprint while the index updates. Also time a single external addition and rename until the new path appears in the app's local file index. |
| A million-character document | Perform 100 insertions, 100 backspaces and 100 wheel steps, each followed by a synchronous draw. Compare frame P50/P95, CPU time per operation and peak footprint. |
| Repeated photo navigation | Open a note with eight local images, scroll, return to plain text and idle for 35 seconds. Measure physical footprint at each checkpoint over three cycles. |

CPU is process user plus system CPU time divided by elapsed time. 100% represents one logical core. Memory is the macOS physical footprint in MiB, including graphics allocations attributed to the process. Peaks in the tables are sampled peaks. Window startup ends at the first on-screen, normal-layer window wider than 500 points. Initial indexing may continue after this point. Debug-script frames measure application work and exclude display presentation latency.

## Reproduction

Build the parent and the candidate with identical compiler options. Copy each binary aside. Run the following from the checkout containing the probe. Keep `FDL_SCRIPT` off for idle measurements. For a long idle measurement, use a sample longer than one minute so that the periodic reconciliation is included.

```sh
cargo build --release --locked --features devtools --bin quiet_md
python3 tools/perf/idle_probe.py target/release/quiet_md stress multi --warmup 20 --seconds 65 --hidden-seconds 16
python3 tools/perf/idle_probe.py target/release/quiet_md short large long board table photo burst
```

The probe prints JSON lines including once-per-second CPU and physical footprint, visible window count, activation at both ends of the interval and the time to discover disk changes. It creates the fixtures before starting the clock. The helper hides only the measured process.

For editing, use the [million-character generator and frame benchmark](../PERFORMANCE.md#reproduce-the-benchmark). For the polling microbenchmark run the existing `add_folder_bench` example on a **temporary** library. It prints the full scan and the mean of 20 warm polls and checks their hashes agree.

## Release observations

The arm64 executable from the release archive was run from a separately identified, locally re-signed test bundle, with one synthetic library per launch. For the short note and the 2,001-note library the window settled for 60 s before a 20 s visible sample and a 12 s hidden sample. For the other content types both the settling and sample intervals were 10 s. The visible windows were inactive at the end of each sample. These are individual observations and the launch times include macOS window enumeration.

| v0.2.0 scene | Mean CPU | Mean footprint (MiB) | First visible window (s) |
|---|---:|---:|---:|
| Short Markdown | 0.305% | 151.8 | 1.24 |
| Short Markdown, hidden | 0.104% | 75.9 | — |
| 2,001-note library | 0.169% | 148.9 | 0.64 |
| 2,001-note library, hidden | 0.201% | 148.7 | — |
| 3,000-paragraph Markdown | 0.301% | 156.3 | 0.59 |
| Example board | 0.139% | 106.0 | 0.55 |
| Example database | 0.164% | 120.9 | 0.57 |

The one-note scenario did not reproduce sustained high idle CPU here. The reporter's OS, window state and library remain unknown. No competing editor was benchmarked.

## Profiling and change

In stack samples of the parent build with 15,001 notes, the background workers repeatedly entered `Store::shape_at → layout::scan`. Each open workspace owned its own two-second polling loop. The timer checked the structure of the entire library even when nothing changed.

The first candidate supplied the exploratory editing and short content samples. The final build adds conservative fallback for coarse timestamps and incomplete walks. The 65-second comparison uses this final build.

The candidate keeps the last shape and the Unix metadata of visited directories and ignore inputs. A poll checks these stamps, then enumerates the tree when an input changes. Empty subdirectories are included. The stamp includes device, inode, modification time and change time. Failed or coarse metadata and partial scans fall back to scanning. A full reconciliation runs at least once a minute while the polling loop is scheduled. Windows and the browser retain full enumeration. The open document's external-content check still runs independently.

Three runs on the same 15,001-note, 300-folder fixture took **10–15 ms** for the full scan and **0.26–0.30 ms** for an unchanged poll (mean of 20 warm polls per run). The example checked that the returned hashes matched. Processor samples and this microbenchmark identify a repeatable cost even when the aggregate process CPU is low.

## Editing under load

Two runs per build on the generated 1,001,307-character document, 100 operations of each kind per run. Ranges below are the two frame P95s, in milliseconds. The patch does not change the typing or rendering path.

| Operation | Parent P95 | Candidate P95 |
|---|---:|---:|
| Insert a character | 6.89–6.93 | 6.04–6.38 |
| Backspace | 6.15–6.44 | 6.45–7.03 |
| Scroll | 3.93–4.31 | 3.83–3.98 |

Three instrumented runs per build confirmed the document title before typing. Consecutive 100-operation phases were measured between benchmark log markers. Each operation draws a frame and yields to the event loop. The process was sampled every 20 ms. The table reports the median of the three runs. Memory carries over from earlier phases, including editor undo history.

| Phase | Parent CPU / peak MiB | Candidate CPU / peak MiB | Parent / candidate CPU ms per operation |
|---|---:|---:|---:|
| Insert | 38.4% / 241.4 | 41.5% / 242.4 | 6.55 / 7.37 |
| Backspace | 41.4% / 278.3 | 42.3% / 278.7 | 7.21 / 7.38 |
| Scroll | 29.6% / 283.0 | 31.5% / 282.4 | 4.01 / 4.32 |

Median process CPU time per edit was higher on the candidate, particularly on insertion (+0.82 ms, 13%). The repeated frame P95s move in both directions. The desktop was shared with other workloads. Editing CPU merits an isolated follow-up before release.

To collect the active-process measurements, generate the library once and run `python3 tools/perf/edit_probe.py <devtools-binary> <generated-library>` for each build. The probe copies the library per run, verifies the document title and emits the native frame timing alongside process CPU and memory.

## Memory after leaving photos

Two notes were used, one plain Markdown and one referencing eight separate local copies of the bundled sample photo. Each cycle opened the photo note, scrolled 50 steps, switched back to text and waited 35 seconds. The harness verified the visible title. Each build had a unique executable path for PID selection by `tools/perf/mem_probe.py`. Physical footprint at the checkpoints, in MiB:

| Checkpoint | Parent | Candidate |
|---|---:|---:|
| Initial text | 172 | 171 |
| Photos, cycles 1 / 2 / 3 | 224 / 205 / 212 | 223 / 218 / 216 |
| Text after 35 s, cycles 1 / 2 / 3 | 188 / 189 / 196 | 188 / 195 / 200 |

Both builds released memory after leaving the images. Both retained more than their first text-only measurement. The final candidate checkpoint was 4 MiB higher than the parent's. Three cycles establish the short-term pattern; checking for a leak requires a longer soak and allocation attribution.

## Whole-process comparison

For the 15,001-note library, each build used a fresh tree with 300 subfolders. The parent and candidate settled for 20 s, sampled for 65 s while visible, then for 16 s while hidden. The 65 s run includes the once-a-minute rescan. The v0.2.0 comparison used 25 s, 30 s and 12 s respectively. The single-window hidden sample followed an external add and rename. Each table cell is **average CPU / average physical footprint in MiB**.

| Scenario | v0.2.0 | Parent | Candidate |
|---|---:|---:|---:|
| One window, visible | 0.92% / 266.1 | 1.07% / 262.9 | 0.20% / 258.7 |
| One window, hidden | 1.03% / 275.0 | 1.00% / 264.3 | 0.18% / 293.5 |
| Two windows, visible | 2.18% / 367.5 | 18.97% / 412.2 | 0.67% / 436.5 |
| Two windows, hidden | 1.88% / 285.8 | 1.35% / 340.3 | 0.34% / 354.2 |

The single-window comparison saved about 0.88 percentage points visible and 0.82 hidden. First visible window for one / two windows took 0.43 / 0.81 s on the parent and 0.59 / 0.50 s on the candidate. Single observations do not establish a startup change. The new file appeared in the local index in 2.95 s and the rename in 2.60 s, versus 4.26 s and 2.21 s on the parent. The polling unit test also exercised deletion, modification without renaming, an initially empty directory, and in-place edits to ignore rules.

**Multi-window CPU still warrants investigation.** The parent had two elevated visible-window runs (20.09% over 12 s and 18.97% over 65 s) and another at 2.76% over 18 s. The v0.2.0 two-window run averaged 2.18% and briefly exceeded 20%. Four additional parent launches did not sustain the profiling trigger (three consecutive seconds above 8% during the observation window). Which windows were unobscured and the exact trigger were not controlled. The poll microbenchmark accounts for the recurring scan cost. The full difference between the two-window observations cannot be attributed to the patch.

### Other workloads

One 12-second visible sample per build after 10 s of settling. Activation varied across launches. These are workload observations on a shared desktop, not estimates of a causal CPU or memory change for each content type.

| Workload | Parent CPU / mean MiB | Candidate CPU / mean MiB | Parent / candidate peak MiB |
|---|---:|---:|---:|
| long | 0.32% / 160.9 | 0.10% / 99.1 | 161.0 / 102.4 |
| board | 0.24% / 148.8 | 0.54% / 114.1 | 217.4 / 117.1 |
| table | 0.08% / 133.5 | 0.12% / 92.9 | 137.5 / 96.6 |
| photo | 0.44% / 164.0 | 0.58% / 166.2 | 164.1 / 195.4 |
| burst | 38.96% / 350.5 | 52.34% / 328.7 | 381.2 / 356.0 |

For the external-write burst, ten new notes arrived at one per second. The 12 s interval emphasizes active indexing. Two longer 20 s samples per build (22 s warm-up) averaged 16.97–20.40% CPU on the parent and 17.40–17.63% on the candidate. The changed library still requires listing and index updates. These runs give no consistent evidence of a burst or memory improvement.

## Follow-up priorities

1. Capture the two-window high-CPU state on the reporter’s platform, including window visibility/occlusion, library size and an on-CPU trace during the sustained interval. Keep #497 open.
2. Profile external-write bursts separately from idle, including listing, memory peaks and time to visibility. Recheck the higher editing CPU on an otherwise idle machine.
3. Repeat on Windows and Linux, on a synced volume and over a longer photo-navigation soak. This run covers local macOS; its percentages do not characterize other platforms or rule out long-session growth.

The repository’s complete local check script passed, including release workspace tests, fixture round trips and both Clippy configurations.

## Sidebar rows that never settled

A second, larger idle cost needs an open folder of a few thousand rows in the sidebar. Each row's place is a spring integrated in absolute y. Past about 50,000 pt (row 1,700 or so) the last substeps of a settling spring are smaller than one `f32` step at that y, so the position stops while the velocity stays above the rest threshold: the spring never settles and the sidebar asks for a frame on every vsync. Any change that moves the rows (a note arriving from outside, a rename) sets it off. The springs now integrate relative to their target, carrying the part lost to rounding; near the origin the motion is the old one to 1e-4 pt (`sidebar_drag::tests::a_deep_row_settles_like_a_shallow_one`). Once every row has settled, a frame reuses the rows and their places instead of stepping 15,000 springs and indexing every id.

Measured 2026-11-29 on the M5 Pro with a temporary library of one folder of 15,000 notes opened in the sidebar (harness-launched, window parked), main `e944886e` against this branch, mean process CPU over 20 s:

| Window(s) | State | main | Branch |
|---|---|---:|---:|
| One | Idle | 0.80% | 0.12% |
| One | After one note added from outside | 28.8% | 0.11% |
| One | After it was renamed | 29.3% | 0.10% |
| Two (plus a Markdown window) | Idle | 2.15% | 0.20–0.70% |
| Two | After one note added from outside | 32.7% | 0.2–0.7% |

Dragging a sidebar row through that folder (`bench 150 dragby 0 ±4`, three alternating runs each): frame mean 5.2–6.4 ms on main, 3.8–5.2 ms on the branch; P95 5.7–9.1 ms against 4.3–6.8 ms. Screenshots of the sidebar at rest, opened, hovered and scrolled, and of `menus.txt`, are identical to main's.

Some two-window runs of both builds still rose to 15–28% for tens of seconds without any change on disk, with no sidebar, card or loading animation asking for frames (checked with logging in each). That trace is the open item in the follow-ups above.

## A folder page's list view

The list view built a row for every entry of the folder on every frame; the grid has drawn only the rows in view (`uniform_list`) for a while. The list does too now; an empty folder keeps its illustration. Same folder of 15,000 notes, `bench 60 noop` and 60 wheel steps, two runs each: a frame took 444–479 ms on main and 1.7–4.3 ms with the change (no frame over 8.3 ms). Screenshots of the list (at rest, hovered, its row menu, scrolled, at the end, one row, empty, back at the top) are identical to main's, and `manual_order.py` (list rows reordered by dragging among its cases) passes.

## At rest: waiting instead of looking

Measured 2026-12-05 against main at `bb6c6ae4` ("before") and the three #497 commits on top (`227434ef`, `f9077321`, `701e5b41`, "after"), with `tools/perf/idle_compare.py` on macOS and `tools/perf/idle_windows.ps1` on Windows. Every app opens the same 2,389-line, 300 KB Markdown file (the repository's docs concatenated) and is left alone; Quiet runs on a temporary library with update checks and telemetry off. CPU is the mean over 60 s after 20 s of settling, 100% = one core, summed over all of an app's processes (WebKit's and Chromium's helpers included); wakeups are idle and interrupt wakeups per second (`top`'s IDLEW). One run per cell at 02:00 with nothing else on the desktop; a second run was cut short by the window guard, and shorter daytime runs agree with it.

### macOS (M5 Pro, macOS 27.2), CPU % / wakeups per second

| Scene | Quiet before | **Quiet after** | MarkText 0.24.0 | SoloMD 5.4.11 | Markdown Preview 0.0.76 |
|---|---:|---:|---:|---:|---:|
| On screen, not frontmost | 0.69 / 21.6 | **0.006 / 0.4** | 0.60 / 22.5 | 0.018 / 2.6 | 0.011 / 2.9 |
| Frontmost, caret in the note | 0.49 / 21.7 | **0.009 / 0.6** | 0.60 / 22.6 | 2.74 / 239 | 0.026 / 1.9 |
| Covered by another window | 0.10 / 4.7 | **0.006 / 0.4** | 1.04 / 22.8 | 0.029 / 2.0 | 0.027 / 2.2 |
| Hidden (⌘H) | 0.12 / 4.9 | **0.009 / 0.4** | 0.76 / 22.4 | 0.025 / 1.9 | 0.010 / 2.2 |
| On screen, 10,000 notes in the sidebar | 0.10 / 3.3 | **0.028 / 0.4** | — | — | — |

The caret blinks for 10 s after the last key or click, then stays drawn, so the frontmost row above is the caret at rest. While it blinks Quiet draws two frames a second, the whole window each time (1.3–1.8 ms): 0.49–0.74% / 15–19 wakeups, about MarkText's level all the time and a fifth of SoloMD's.

### Windows 11 (sida-windows, NVIDIA GPU), CPU % / context switches per second

| Scene | Quiet before | **Quiet after** |
|---|---:|---:|
| In front | 0.93 / 388 | **0.050 / 64** |
| Another window in front | 1.08 / 388 | **0.075 / 63** |
| Minimised | 0.82 / 401 | **0.050 / 64** |

Before, the main thread woke 225 times a second and the vsync thread 93 (it invalidated every window at every vsync). After, both are near zero; the 64 left are one thread started by the NVIDIA driver (`nvwgf2umx.dll`), there in both builds. The "another window in front" scene could not take the foreground away from the measured window from a scheduled task, so it measures the same state as "in front".

### What changed

- Library, folder and open-note changes come from the system (FSEvents on macOS, `ReadDirectoryChangesW` on Windows, `disk_watch.rs`) instead of a scan every two seconds; a slow full reconciliation remains as a safety net. Linux keeps its timers.
- Timers that ran at rest now sleep until their next due time or an event: settings and folder lists, the shared store, reminders and countdowns, image loading, the single-instance socket and external file opens (`local_files.rs`; an empty batch no longer wakes its consumer, which had spun one core on Windows and Linux). The update check looks every 5 minutes instead of every few seconds.
- Windows draws on demand (vendor patch 0099): the vsync thread parks on a condition variable until a window asks for a frame, skips hidden and minimised windows, and keeps going only while Direct Manipulation scrolls or coasts. macOS's display link already paused at rest.

### What is left

- The caret's blink itself (above); after 10 s it costs nothing.
- On Windows, the GPU driver's own thread.
- About one wakeup every two seconds on macOS from the system frameworks.
