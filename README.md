# Aegis v1.0.0

## Status (v1.0.0 — Complete & Archived)

v1.0.0 completes Aegis's planned feature and documentation roadmap. The tagged release preserves the code and documentation as a read-only archival snapshot for study and reference.

## Documentation & Project Files

| File | Contents |
| --- | --- |
| [Architecture](docs/ARCHITECTURE.md) | Boot, memory management, scheduling, AegisFS, and VirtIO internals |
| [System calls](docs/SYSCALLS.md) | The 36-call EL0 ABI, register convention, and data layouts |
| [Building and testing](docs/BUILDING.md) | Stable Rust, the QEMU runner, and regression verification |
| [Changelog](CHANGELOG.md) | Release history through v1.0.0 |
| [MIT License](LICENSE) | Project license |
| [Contributing](CONTRIBUTING.md) | Engineering conventions and verification |
| [Security](SECURITY.md) | Isolation model and archival policy |
| [Code of Conduct](CODE_OF_CONDUCT.md) | Contributor Covenant and contact |

## Overview & Design Constraints

Aegis is a bare-metal ARM64 hobbyist kernel targeting `aarch64-unknown-none` on QEMU's `virt` machine. It runs across 4 Cortex-A72 SMP cores at `EL1`, exposes an interactive shell over the PL011 serial console, and executes concurrent, isolated `EL0` ELF64 user programs with per-process 4 KiB virtual address spaces.

- SMP-safe VirtIO-Balloon and batched DMA VirtIO-Console complement VirtIO-Blk, VirtIO-RNG, and VirtIO-Net. Use `balloon` and `vmstat` at `aegis>` to manage balloon pages and inspect all five devices. At `sh>`, `vmstat.elf` reads device availability and console and balloon counters through `SYS_VMSTAT` (229). Its `--balloon-test` option exercises `SYS_BALLOON` (230) with four 4 KiB pages.
- AegisFS supports hierarchical directories. Paths normalize `.` and `..`, and EL0 processes start at `/` or inherit their parent's working directory on spawn. Use `mkdir.elf`, `rmdir.elf`, `mv.elf`, `ls.elf [path]`, and the `sh.elf` built-ins `cd` and `pwd`.
- EL0 programs use `SYS_CLOCK_GETTIME` (222) and `SYS_NANOSLEEP` (221) for nanosecond monotonic uptime and interruptible deadline sleeps. The scheduler uses 32 KiB kernel stacks. `sleep.elf` accepts positive durations in milliseconds or seconds.
- `SYS_PROCINFO` (223) exposes active EL0 processes to `ps.elf`. In `sh.elf`, a trailing `&` starts a command or pipeline in the background. Use `jobs` to list active jobs and `wait [pid]` to wait for one or all jobs.
- Aegis builds with stable Rust and enables FP/SIMD on every core. Thread context switches and exception trap frames preserve all 32 NEON registers (`q0`–`q31`) along with `FPCR` and `FPSR`.
- `SYS_MMAP` (212), `SYS_MUNMAP` (213), and `SYS_MPROTECT` (220) manage dynamic `EL0` pages. Instruction and data aborts from `EL0` terminate the faulting process with SIGSEGV status `-139` and leave the kernel running. Process teardown reclaims remaining mappings, including those of faulting children. `memtest.elf` checks mapping, permission changes, and child fault recovery.
- The SMP-safe VirtIO-Net driver uses split RX and TX virtqueues and a zero-allocation Ethernet, ARP, IPv4, ICMP, and UDP stack. The kernel shell provides `netinfo` and `ping`. EL0 programs use `SYS_NETINFO` (216), `SYS_PING` (217), `SYS_UDP_SENDTO` (218), and `SYS_UDP_RECVFROM` (219). The `sh.elf` built-in `netinfo` reports the guest network configuration, and `ping.elf` sends ICMP echo requests.
- `SYS_SYSINFO` supplies memory, CPU, and uptime telemetry to `free.elf`. The `sh.elf` built-in `pid` prints the caller's process ID via `SYS_GETPID`.
- The kernel initializes `argc` and `argv` for EL0 programs and forwards arguments through `SYS_SPAWN`. `SYS_KILL` (210) supports SIGINT and SIGKILL, and Ctrl-C interrupts the foreground child while keeping the interactive shell alive. `SYS_READDIR` (211) enumerates immediate children of the caller's working directory.
- The EL0 shell runs standalone `echo.elf`, `cat.elf`, `ls.elf`, and `wc.elf` with pipelines and file redirection. Children inherit descriptors through table cloning with reference-counted pipe endpoints. `SYS_DUP2` (208) redirects descriptors, and `SYS_GETRANDOM` (209) provides SMP-safe VirtIO-RNG entropy to commands such as `rand`.
- AegisFS (`AEGISFS1`) persists files on a writable 256 KiB VirtIO block image. The block driver serializes `VIRTIO_BLK_T_OUT` requests across cores. AegisFS stores file data in contiguous extents, grows them in eight-sector increments, and writes directory updates back to the disk.
- The kernel links at `0xFFFF_FF80_4008_0000` in `TTBR1_EL1` and maps RAM and MMIO linearly with `PHYS_OFFSET = 0xFFFF_FF80_0000_0000`. Per-process `TTBR0_EL1` tables carry only lower-half `EL0` mappings with 16-bit ASIDs, saving the L2 frame previously needed for the kernel RAM identity map. Syscall buffer validation bounds-checks the start and end before probing each page with `AT S1E0R` or `AT S1E0W`.
- The kernel uses `phys_to_virt` to access PL011, GICv2, and VirtIO MMIO registers and dereference PMM frames. All VirtIO queue and buffer DMA addresses and the PSCI `CPU_ON` entry point use physical addresses produced by `virt_to_phys`.
- Per-process file descriptors support console I/O, AegisFS reads and writes, and SMP-safe bounded IPC pipes. `EL0` programs can create, truncate, and append files with `O_CREAT`, `O_TRUNC`, and `O_APPEND`, and remove files with `SYS_UNLINK`. Both `aegis>` and the `EL0` shell `sh.elf` provide `fsinfo`, `touch`, `write`, `append`, and `rm`.
- Core subsystems include 4-core SMP bring-up via PSCI `CPU_ON` over `hvc #0`, `TPIDR_EL1`-backed `CpuLocal` per-core state, banked GICv2 CPU interfaces with per-core 100 Hz physical timers, 4-core preemptive round-robin scheduling with per-task `TTBR0_EL1` switching, `IrqSpinLock` and `WaitQueue` synchronization, SMP-serialized PL011 serial I/O, and a VirtIO MMIO v2 block driver.
- Kernel source is entirely freestanding Rust (`no_std`, `no_main`) and AArch64 assembly. It uses Rust's `core` and `alloc` libraries and has zero external crate dependencies.
- Repository history uses one atomic Conventional Commit per file change.

## Architecture & Subsystems

| File | Responsibility |
| --- | --- |
| [`src/boot.S`](src/boot.S) | Brings the bootstrap processor (BSP) to EL1, clears `.bss`, and provides `secondary_entry` for PSCI-started application processors (APs). Both paths enable FP/SIMD through `CPACR_EL1.FPEN`, enable the MMU, move their stacks and `VBAR_EL1` into the higher half, and branch to higher-half Rust entry points. |
| [`src/main.rs`](src/main.rs) | Initializes kernel subsystems on Core 0, brings up secondary cores, initializes the 4 KiB PMM and verifies the 3-level page table lifecycle, runs `secondary_main` on cores 1–3, mounts AegisFS, checks heap and exception handling at boot, and starts the shell and demo workers. Probes VirtIO-Blk, VirtIO-RNG, VirtIO-Net, VirtIO-Balloon, and VirtIO-Console. Sends the boot banner as a VirtIO-Console DMA batch when available. |
| [`src/platform.rs`](src/platform.rs) | Defines physical RAM and MMIO addresses, `PAGE_SIZE`, `PHYS_OFFSET`, and the `phys_to_virt` and `virt_to_phys` direct-map conversions. |
| [`src/pmm.rs`](src/pmm.rs) | Tracks 4 KiB physical frames in a locked bitmap from the physical address of `__heap_end` to `0x4800_0000`. Returns physical frame addresses and zeroes frames through their higher-half aliases. |
| [`src/smp.rs`](src/smp.rs) | Brings up secondary cores via PSCI `CPU_ON` (`hvc #0`), manages `TPIDR_EL1`-backed `CpuLocal` per-core state and counters, and tracks online CPUs. |
| [`src/mmu.rs`](src/mmu.rs) | Configures 4 KiB granules, 39-bit VA ranges, and 16-bit ASIDs. Owns the shared higher-half `TTBR1_EL1` map and temporary boot identity map, and switches kernel threads to an empty `TTBR0_EL1`. `protect_4k_asid` updates the permissions of a mapped 4 KiB user page and invalidates its translation across cores for the specified ASID. `unmap_4k_asid` invalidates the translation and reclaims empty L3 and L2 tables. |
| [`src/allocator.rs`](src/allocator.rs) | Implements the global heap allocator with an address-ordered free list, block coalescing, and allocation statistics. |
| [`src/sync.rs`](src/sync.rs) | Provides IRQ-safe `IrqSpinLock` synchronization and interrupt save/restore helpers. |
| [`src/exceptions.S`](src/exceptions.S) | Defines EL1 and EL0 exception vectors, saves and restores trap frames including `q0`–`q31`, `FPCR`, and `FPSR`, and enters EL0 with `argc` in `x0` and `argv` in `x1`. |
| [`src/exceptions.rs`](src/exceptions.rs) | Defines the EL1 and EL0 trap frame layouts, including NEON and FP state. Dispatches timer and UART interrupts and EL0 syscalls, including directory operations, `SYS_VMSTAT`, and `SYS_BALLOON`. Validates user buffers with `AT S1E0R` and `AT S1E0W`, delivers pending signals at EL0 exception return, and routes EL0 instruction and data aborts to process teardown. |
| [`src/gic.rs`](src/gic.rs) | Configures the GICv2 distributor (routing UART0 SPI to Core 0), initializes banked per-core CPU interfaces and timer PPIs, and acknowledges and completes interrupts. |
| [`src/timer.rs`](src/timer.rs) | Programs each core's EL1 physical timer for 100 Hz ticks, updates per-core tick and idle counters, and tracks global millisecond uptime on Core 0. Computes nanosecond monotonic uptime from the architectural counter and its frequency. |
| [`src/scheduler.rs`](src/scheduler.rs) | Manages kernel and `EL0` threads across all 4 SMP cores with 32 KiB kernel stacks for spawned threads, per-core idle threads, per-task `TTBR0_EL1` switching, `spawn_with_ttbr0`, `join`, `WaitQueue` blocking, and IRQ-safe preemptive round-robin scheduling. Checks millisecond and nanosecond deadlines on timer ticks, supports interruptible wakeups, and exposes task state queries. Defines the thread context layout, including NEON and FP state. |
| [`src/context.S`](src/context.S) | Saves and restores thread contexts including `q0`–`q31`, `FPCR`, and `FPSR`, and enters new threads through a trampoline. |
| [`src/uart.rs`](src/uart.rs) | Drives PL011 serial I/O, queues received bytes in a ring buffer, and routes Ctrl-C (`0x03`) to the foreground EL0 child as SIGINT. |
| [`src/virtio.rs`](src/virtio.rs) | Discovers VirtIO MMIO v2 devices and implements split virtqueue descriptor management. |
| [`src/blk.rs`](src/blk.rs) | Reads and writes 512-byte sectors through VirtIO MMIO v2. Serializes `VIRTIO_BLK_T_IN` and `VIRTIO_BLK_T_OUT` requests across cores, accesses registers through the direct map, and submits physical DMA addresses. |
| [`src/rng.rs`](src/rng.rs) | Detects VirtIO-RNG over MMIO v2 and serializes device-writable entropy requests across cores through a receive split virtqueue. |
| [`src/net_dev.rs`](src/net_dev.rs) | Drives VirtIO-Net over MMIO v2 with SMP-safe split RX and TX virtqueues and preallocated DMA buffers. |
| [`src/balloon.rs`](src/balloon.rs) | Batches 4 KiB page frame numbers into two split virtqueues and tracks up to 1,024 reserved PMM frames (4 MiB) under an IRQ-safe lock. Returns pages to PMM after the device acknowledges deflation and reports the host target and current balloon size. |
| [`src/console_dev.rs`](src/console_dev.rs) | Drives VirtIO-Console port 0 with eight preposted 512-byte RX buffers and one DMA descriptor per TX batch. Tracks TX bytes, TX batches, and RX bytes under an IRQ-safe lock. |
| [`src/net.rs`](src/net.rs) | Implements zero-allocation Ethernet, ARP resolution and caching, IPv4, ICMP echo, and UDP send and receive with a bounded datagram queue. |
| [`src/fs.rs`](src/fs.rs) | Mounts AegisFS (`AEGISFS1`), normalizes paths, and manages hierarchical directory entries and contiguous file extents. `entry_in_dir` enumerates immediate children with their types. Moving a directory updates its descendants' stored paths. Existing flat root files retain their on-disk format. |
| [`src/fd.rs`](src/fd.rs) | Manages console, AegisFS, and pipe descriptors. Implements `dup2` and table cloning, copying each file's access flags and current byte offset. |
| [`src/pipe.rs`](src/pipe.rs) | Implements SMP-safe IPC with bounded 1024-byte ring buffers, blocking reads and writes, and reference-counted endpoint cloning. Readers see EOF after the last writer closes. Writers receive `EPIPE` after the last reader closes. |
| [`src/user.rs`](src/user.rs) | Loads and reaps `EL0` ELF64 processes with user-only page tables, 16-bit ASIDs, `W^X` ELF mappings, and an unmapped stack guard. Builds the initial argument stack, inherits descriptors and the working directory on spawn, tracks dynamic mappings and their permissions, and reclaims them during teardown. Resolves filesystem paths against the caller's working directory. Reports EL0 instruction and data aborts to the parent as exit status `-139`. Implements monotonic clock and sleep syscalls and enumerates active processes with PID, parent PID, state, page count, and executable name. Handles system telemetry, network configuration, ICMP echo, and UDP syscalls. Implements `SYS_VMSTAT` for VirtIO telemetry and `SYS_BALLOON` for balloon control. |
| [`src/shell.rs`](src/shell.rs) | Consumes buffered UART input and dispatches kernel shell commands for entropy, AegisFS file and directory operations, system telemetry, and foreground and background ELF execution. Provides `mkdir`, `rmdir`, `mv`, `ls [path]`, `netinfo`, and `ping`, plus `balloon` for page reclamation and `vmstat` for VirtIO status and metrics. |
| [`user/hello.rs`](user/hello.rs) | Freestanding `EL0` userspace demo program linked at `0x0040_0000` exercising `SYS_WRITE`, `SYS_SLEEP_MS`, `SYS_SCHED_YIELD`, and `SYS_EXIT`. |
| [`user/sh.rs`](user/sh.rs) | Interactive `EL0` shell linked as `sh.elf`. Provides `cd` and `pwd`, forwards arguments, connects pipeline stages through inherited descriptors, redirects I/O, and tracks up to eight background jobs. Checks for completed jobs before each prompt and provides `jobs` and `wait` to manage them. |
| [`user/wc.rs`](user/wc.rs) | Freestanding `wc.elf` filter that prints newline, whitespace-delimited word, and byte counts for standard input. |
| [`user/echo.rs`](user/echo.rs) | Freestanding `echo.elf` utility that writes its arguments separated by spaces and ends with a newline. |
| [`user/cat.rs`](user/cat.rs) | Freestanding `cat.elf` utility that streams its file arguments or standard input to standard output. |
| [`user/ls.rs`](user/ls.rs) | Freestanding `ls.elf` utility that lists the working directory or a supplied path and prints `<DIR>` for directories and byte sizes for files. |
| [`user/mkdir.rs`](user/mkdir.rs) | Freestanding `mkdir.elf` utility that creates directories with `SYS_MKDIR`. |
| [`user/rmdir.rs`](user/rmdir.rs) | Freestanding `rmdir.elf` utility that removes empty directories with `SYS_RMDIR`. |
| [`user/mv.rs`](user/mv.rs) | Freestanding `mv.elf` utility that moves or renames a file or directory with `SYS_RENAME`. |
| [`user/free.rs`](user/free.rs) | Freestanding `free.elf` utility that prints total, used, and free PMM frames and KiB, online CPUs, and uptime in milliseconds using `SYS_SYSINFO`. |
| [`user/vmstat.rs`](user/vmstat.rs) | Freestanding `vmstat.elf` utility that prints device availability and console and balloon counters using `SYS_VMSTAT`. With `--balloon-test`, inflates and deflates four pages through `SYS_BALLOON` and prints `[vmstat] balloon-ok` on success. |
| [`user/memtest.rs`](user/memtest.rs) | Freestanding `memtest.elf` utility that checks mapping, unmapping, and read-only and read-write permission changes. Spawns a child that writes to a read-only page, checks that `SYS_WAITPID` returns `-139`, and leaves a two-page mapping for process teardown. |
| [`user/ping.rs`](user/ping.rs) | Freestanding `ping.elf` utility that uses `SYS_PING` to print ICMP echo reply times and packet loss. |
| [`user/ps.rs`](user/ps.rs) | Freestanding `ps.elf` utility that lists active EL0 processes using `SYS_PROCINFO` and reports memory in KiB. |
| [`user/sleep.rs`](user/sleep.rs) | Freestanding `sleep.elf` utility that parses a positive duration and samples `SYS_CLOCK_GETTIME` before and after waiting with `SYS_NANOSLEEP`. |
| [`linker.ld`](linker.ld) | Links the kernel at `0xFFFF_FF80_4008_0000`, derives physical load addresses and a physical boot entry at `0x4008_0000`, and reserves space for the boot stack and 16 MiB heap. |

## QEMU `virt` Memory Map

`TTBR0_EL1` covers the 39-bit lower half and uses the following user virtual layout.

| Address | Region |
| --- | --- |
| `0x0040_0000..0x007F_DFFF` | Per-process `EL0` ELF64 virtual address space (3-level 4 KiB `L3` pages, `W^X`, non-global 16-bit ASID). |
| `0x007F_E000..0x007F_EFFF` | Unmapped 4 KiB `EL0` stack guard page. |
| `0x007F_F000..0x007F_FFFF` | Per-process 4 KiB `EL0` user stack (`UserRw`, `UXN=1, PXN=1`, stack top `0x0080_0000`). |
| `0x0100_0000..0x1000_0000` (exclusive upper bound) | Per-process dynamic `EL0` mappings, with up to 64 mapped 4 KiB pages per process. |

`TTBR1_EL1` provides EL1 access to the following physical regions through their higher-half aliases.

| Region | Physical address | Higher-half alias |
| --- | --- | --- |
| GICv2 distributor and CPU interface | `0x0800_0000`, `0x0801_0000` | `0xFFFF_FF80_0800_0000`, `0xFFFF_FF80_0801_0000` |
| PL011 UART0 | `0x0900_0000` | `0xFFFF_FF80_0900_0000` |
| VirtIO MMIO v2 bus (32 slots, 512 bytes each) | `0x0A00_0000..0x0A00_4000` | `0xFFFF_FF80_0A00_0000..0xFFFF_FF80_0A00_4000` |
| RAM (128 MiB, including the DTB, boot stacks, heap, and PMM pool) | `0x4000_0000..0x4800_0000` | `0xFFFF_FF80_4000_0000..0xFFFF_FF80_4800_0000` |
| Kernel image start | `0x4008_0000` | `0xFFFF_FF80_4008_0000` |

Run `mem` or `meminfo` in the shell to inspect live heap bounds and 4 KiB physical frame pool statistics.

## `EL0` Syscall ABI (`SVC #0`)

Aegis v1.0.0 implements 36 syscalls. Unassigned numbers return `-38` (`ENOSYS`). The [syscall reference](docs/SYSCALLS.md) includes the binary layouts and error codes.

The AArch64 syscall convention uses `x8` for the syscall number, `x0`–`x4` for arguments, and `x0` for the return value or negative errno such as `-9` `EBADF`, `-14` `EFAULT`, or `-38` `ENOSYS`. The kernel returns `-EFAULT` if the buffer pointer or its saturated exclusive end reaches `0x0000_0080_0000_0000`. This rejects higher-half kernel addresses and arithmetic overflow before any translation probe. Under the active `TTBR0_EL1`, the kernel validates each spanned 4 KiB page with hardware `AT S1E0R` before reading it and `AT S1E0W` before writing it. Processes launched by the kernel shell start with `fd 0` for console input and `fd 1` and `fd 2` for console output. EL0 children receive a clone of their parent's descriptor table.

At program entry, `x0` holds `argc` and `x1` holds the user virtual address of `argv`. The 4 KiB stack page contains NUL-terminated UTF-8 strings and an 8-byte-aligned array of their pointers followed by a NULL pointer. The initial `SP_EL0` is 16-byte aligned. The argument limit is 16 entries and 1024 bytes total for strings, terminators, and pointers. A larger payload returns `-7` (`E2BIG`).

| Number (`x8`) | Name | Arguments | Behavior |
| --- | --- | --- | --- |
| `57` | `SYS_CLOSE` | `x0=fd` | Closes a descriptor. Returns `0` or negative errno. |
| `63` | `SYS_READ` | `x0=fd`, `x1=ptr`, `x2=len` | Reads up to one page into the user buffer from console input, a file, or a pipe. Returns bytes read, `0` at EOF, or negative errno. |
| `64` | `SYS_WRITE` | `x0=fd`, `x1=ptr`, `x2=len` | Writes to console output, a writable file, or a pipe. Returns bytes written or negative errno. |
| `93` | `SYS_EXIT` | `x0=code` | Switches back to the empty `TTBR0_EL1`, closes descriptors, releases address-space frames and ASID, and terminates the process with a signed 32-bit status. |
| `124` | `SYS_SCHED_YIELD` | — | Yields the CPU to the next runnable thread. Returns `0`. |
| `200` | `SYS_SLEEP_MS` | `x0=ms` | Sleeps the calling thread for `ms` milliseconds on the 100 Hz timer. Returns `0`. |
| `201` | `SYS_OPEN` | `x0=path_ptr`, `x1=path_len`, `x2=flags` | Opens an AegisFS file by its UTF-8 path. Returns a descriptor or negative errno. |
| `202` | `SYS_PIPE` | `x0=pair_ptr` | Writes the read and write descriptors, in that order, to a user array of two `u32` values. Returns `0` or negative errno. |
| `203` | `SYS_SPAWN` | `x0=path_ptr`, `x1=path_len`, `x2=argv_ptr`, `x3=argc` | Starts an ELF with inherited descriptors and working directory. The kernel can resolve a bare executable name from the root when the local executable is missing or the resolved path is too long. `argv_ptr` addresses `argc` pairs of `usize` values `(ptr, len)`. A zero `argv_ptr` or `argc` defaults to one argument containing the path. Returns the child PID or negative errno. |
| `204` | `SYS_WAITPID` | `x0=pid` | Waits for the specified child process. Returns its signed exit status or negative errno. |
| `205` | `SYS_UPTIME_MS` | — | Returns elapsed uptime in milliseconds. |
| `206` | `SYS_UNLINK` | `x0=path_ptr`, `x1=path_len` | Removes an AegisFS file. Returns `0` or negative errno such as `-2` (`ENOENT`). |
| `207` | `SYS_FSINFO` | `x0=stats_ptr` | Writes five `u32` counters for total, used, and free sectors, then active and maximum directory entries. Active entries include both files and directories. Returns `0` or negative errno. |
| `208` | `SYS_DUP2` | `x0=oldfd`, `x1=newfd` | Clones an open descriptor into `newfd`, closing the destination first when the descriptors differ. Returns `newfd` or `-9` (`EBADF`). |
| `209` | `SYS_GETRANDOM` | `x0=buf_ptr`, `x1=len` | Writes up to 256 bytes of VirtIO-RNG entropy to the validated buffer. Returns the count or negative errno, including `-19` (`ENODEV`) when the device is unavailable. |
| `210` | `SYS_KILL` | `x0=pid`, `x1=sig` | Signals an active EL0 process with SIGINT (`2`) or SIGKILL (`9`). Returns `0` on success or `-3` (`ESRCH`) for an inactive PID. The waiter receives `-128 - sig` after teardown. |
| `211` | `SYS_READDIR` | `x0=index`, `x1=name_ptr`, `x2=name_cap`, `x3=size_out_ptr` | Enumerates immediate children of the current working directory. Writes the zero-based entry's basename bytes and its size as a `usize`. Returns the name length, `0` at the end, or negative errno such as `-34` (`ERANGE`) for insufficient name capacity. |
| `212` | `SYS_MMAP` | `x0=addr_hint`, `x1=len`, `x2=prot` | Maps zeroed pages in `0x0100_0000..0x1000_0000`. A nonzero hint must be page-aligned and within the range. The kernel uses it if the requested span fits and is free, otherwise it selects the first available span. Returns the mapped address or negative errno. |
| `213` | `SYS_MUNMAP` | `x0=addr`, `x1=len` | Unmaps a fully mapped range starting at a page-aligned address. Releases backing frames and any empty page tables. Returns `0` or negative errno. |
| `214` | `SYS_GETPID` | — | Returns the calling process ID or negative errno. |
| `215` | `SYS_SYSINFO` | `x0=info_ptr` | Writes a 40-byte C-layout `SysInfo` containing five `u64` fields in order `uptime_ms`, `total_frames`, `free_frames`, `used_frames`, and `online_cpus`. Returns `0` or negative errno. |
| `216` | `SYS_NETINFO` | `x0=info_ptr` | Writes a 20-byte C-layout `NetInfo` and returns `0` or `-14` (`EFAULT`). Fields in order are `available: u8`, `mac: [u8; 6]`, `_pad: u8`, `ip: [u8; 4]`, `netmask: [u8; 4]`, and `gateway: [u8; 4]`. |
| `217` | `SYS_PING` | `x0=dst_ip_be`, `x1=seq`, `x2=timeout_ms` | Sends an ICMP echo request with a `u16` sequence number and a timeout clamped to 1–5000 ms. Returns round-trip milliseconds, `-19` (`ENODEV`), or `-110` (`ETIMEDOUT`). |
| `218` | `SYS_UDP_SENDTO` | `x0=dst_ip_be`, `x1=src_port`, `x2=dst_port`, `x3=buf_ptr`, `x4=len` | Sends up to 512 bytes using `u16` ports. Returns bytes sent, `-19` (`ENODEV`), `-22` (`EINVAL`), or `-14` (`EFAULT`). |
| `219` | `SYS_UDP_RECVFROM` | `x0=local_port`, `x1=buf_ptr`, `x2=cap`, `x3=meta_ptr` | Dequeues a datagram for the `u16` port and copies up to `cap` bytes, capped at 512. An optional nonzero `meta_ptr` receives `[src_ip_be, src_port as u32]`. Returns bytes copied, `0` if the queue has no datagram for the port, `-19` (`ENODEV`), or `-14` (`EFAULT`). |
| `220` | `SYS_MPROTECT` | `x0=addr`, `x1=len`, `x2=prot` | Changes permissions for a fully mapped dynamic range starting at a page-aligned address. Returns `0` or negative errno. |
| `221` | `SYS_NANOSLEEP` | `x0=req_ptr` | Reads a 16-byte C-layout `TimeSpec` with `tv_sec: u64` and `tv_nsec: u64`. Requires `tv_nsec < 1_000_000_000` and caps each request at 60 seconds. Returns `0` on deadline completion or negative errno. |
| `222` | `SYS_CLOCK_GETTIME` | `x0=time_ptr` | Writes monotonic uptime as seconds and nanoseconds into a `TimeSpec`. Returns `0` or negative errno. |
| `223` | `SYS_PROCINFO` | `x0=index`, `x1=info_ptr` | Writes a 64-byte C-layout `ProcInfo` for the zero-based active EL0 process index. Fields in order are `pid`, `ppid`, `state`, `pages`, and `name_len` as `u32`, followed by `name: [u8; 44]`. States are running (`1`), ready (`2`), and blocked (`3`). Returns `1` for a record, `0` at the end, or negative errno. |
| `224` | `SYS_MKDIR` | `x0=path_ptr`, `x1=path_len` | Creates a directory under an existing parent. Returns `0` or negative errno. |
| `225` | `SYS_RMDIR` | `x0=path_ptr`, `x1=path_len` | Removes an empty directory. Returns `0` or negative errno. |
| `226` | `SYS_RENAME` | `x0=old_ptr`, `x1=old_len`, `x2=new_ptr`, `x3=new_len` | Moves or renames a file or directory to an unused path. Returns `0` or negative errno. |
| `227` | `SYS_CHDIR` | `x0=path_ptr`, `x1=path_len` | Sets the caller's working directory. Returns `0`, `-2` (`ENOENT`) for a missing target, `-20` (`ENOTDIR`) for a file, or another negative errno. |
| `228` | `SYS_GETCWD` | `x0=buf_ptr`, `x1=cap` | Writes the working directory as an absolute path without a trailing NUL. Returns the byte count or `-34` (`ERANGE`) if the buffer is too small. |
| `229` | `SYS_VMSTAT` | `x0=out_ptr` | Writes a 48-byte C-layout `VmStat` record to a validated writable buffer. Returns `0` or `-14` (`EFAULT`). |
| `230` | `SYS_BALLOON` | `x0=op`, `x1=pages` | Operation `0` returns the current balloon size in pages. Operations `1` (inflate) and `2` (deflate) accept 1–256 pages and return the count changed, which can be less than requested. Returns `-19` (`ENODEV`) when the device is unavailable, `-22` (`EINVAL`) for an invalid operation, invalid count, or deflate driver error, and `-12` (`ENOMEM`) for an inflate driver error. |

`VmStat` contains five `u8` availability flags in block, RNG, network, console, and balloon order, followed by three padding bytes. It then holds four `u64` values for console TX bytes, TX batches, RX bytes, and inflated pages, followed by the host target in pages as a `u32` and four padding bytes.

AegisFS resolves absolute paths from `/` and relative paths from the caller's working directory. Normalization removes repeated separators and `.` components, resolves `..` up to the root, and allows up to 47 bytes in the resulting root-relative path. The kernel shell resolves paths from `/`.

IPv4 syscall arguments and UDP source metadata use the numeric `u32` value from `u32::from_be_bytes(ip_octets)`. `NetInfo` reports the QEMU user-mode network configuration with guest IPv4 `10.0.2.15/24` and gateway `10.0.2.2`.

Open access modes are `O_RDONLY = 0`, `O_WRONLY = 1`, and `O_RDWR = 2`. Combine an access mode with `O_CREAT = 0x40` to create a missing file, `O_TRUNC = 0x200` to truncate a file opened for writing, or `O_APPEND = 0x400` to write at the current end of file. Successful file reads and writes advance the descriptor offset. Access violations return `-9` (`EBADF`).

The memory syscalls require a nonzero length and round it up to a 4 KiB page boundary. `SYS_MMAP` and `SYS_MPROTECT` use `PROT_READ = 1`, `PROT_WRITE = 2`, and `PROT_EXEC = 4`, with `PROT_NONE = 0` blocking access. The ELF loader enforces W^X on loaded pages. Dynamic mappings allow write and execute permissions to be set independently. When an EL0 instruction or data abort occurs, the kernel closes the process's descriptors and releases its address space. `SYS_WAITPID` returns `-139` to the parent.

## Prerequisites & Quickstart

Install Rustup and QEMU. The repository selects `channel = "stable"` in `rust-toolchain.toml` and `aarch64-unknown-none` in `.cargo/config.toml`. Cargo uses the target's prebuilt `core` and `alloc` libraries with the standard stable build commands below. Run them from the repository root on macOS with Homebrew. [Rustup](https://rustup.rs/)

```sh
rustup target add --toolchain stable aarch64-unknown-none
brew install qemu
cargo run
```

`cargo run` compiles `hello.elf`, `sh.elf`, `wc.elf`, `echo.elf`, `cat.elf`, `ls.elf`, `free.elf`, `memtest.elf`, `ping.elf`, `ps.elf`, `sleep.elf`, `mkdir.elf`, `rmdir.elf`, `mv.elf`, and `vmstat.elf` at `0x0040_0000` and packs them with `motd.txt` and `readme.txt` into a 256 KiB AegisFS `disk.img` when missing or stale. The runner boots QEMU `virt` with four Cortex-A72 CPUs, 128 MiB of RAM, VirtIO-Blk, VirtIO-RNG, VirtIO-Net with user-mode networking, VirtIO-Balloon, and VirtIO-Console. File changes persist across boots that reuse the same disk image. At `aegis>`, enter `exec sh.elf` to open the `sh>` userspace prompt. Use `exit` to return to `aegis>` and `halt` to power off the guest.

Build an optimized image with `cargo build --release`. The ELF binary is written to `target/aarch64-unknown-none/release/aegis`.

To boot the prebuilt kernel, place `aegis-v1.0.0-aarch64.elf` in the root of the v1.0.0 checkout and run the command below. The runner uses the same Rust target to build the userspace programs when it generates `disk.img`. [v1.0.0 release](https://github.com/itssuross/aegis/releases/tag/v1.0.0)

```sh
./scripts/run-qemu.sh ./aegis-v1.0.0-aarch64.elf
```

With an existing AegisFS `disk.img`, boot the optimized image directly with QEMU.

```sh
qemu-system-aarch64 -M virt -cpu cortex-a72 -smp 4 -m 128M \
  -nographic -serial mon:stdio -global virtio-mmio.force-legacy=false \
  -drive file=disk.img,if=none,format=raw,cache=writethrough,id=hd0 \
  -device virtio-blk-device,drive=hd0 -device virtio-rng-device \
  -netdev user,id=net0 -device virtio-net-device,netdev=net0 \
  -device virtio-balloon-device \
  -device virtio-serial-device,id=aegis_serial,max_ports=1 \
  -chardev null,id=aegis_console \
  -device virtconsole,bus=aegis_serial.0,chardev=aegis_console \
  -kernel target/aarch64-unknown-none/release/aegis
```

The QEMU regression suite builds both profiles and checks v1.0.0 `info` output, higher-half telemetry, SMP bring-up, concurrent `exec-stress 4`, AegisFS persistence, entropy, and VirtIO-Net initialization. It exercises argv forwarding, pipelines, redirection, invalid-PID handling, and foreground Ctrl-C. The directory tests use `mkdir.elf`, `cd`, `pwd`, `mv.elf`, path-aware `ls.elf`, and `rmdir.elf`, with relative file I/O inside a subdirectory. The suite checks networking from both shells, including `netinfo` and two gateway replies with 0% loss from `ping.elf 10.0.2.2 2` at `sh>`. It also verifies `pid`, `free.elf`, `memtest.elf` fault recovery, `ps.elf`, and foreground and background `sleep.elf` runs.

The suite checks the VirtIO-Console boot banner and TX counters, runs an eight-page balloon cycle from `aegis>`, and exercises `vmstat.elf` and its four-page `--balloon-test` from `sh>`. After the EL0 shell exits, it checks that `meminfo` reports zero used PMM frames before halt. On Apple Silicon macOS with 16 KiB host pages, the suite allows QEMU's specific balloon backing-page notice and treats other QEMU and kernel warnings as failures.

```sh
./scripts/test-qemu.sh
```

## Interactive Shell Commands

| Command | Effect |
| --- | --- |
| `help` | Lists available commands. |
| `info` | Shows the kernel version, exception level, CPU ID (`MIDR_EL1`), MMU status, `TTBR1_EL1` kernel VMA, and timer counter frequency. |
| `cpuinfo` | Shows online CPU count and per-core state, timer ticks, idle ticks, and context switch counters. |
| `uptime` | Shows elapsed uptime from the 100 Hz timer. |
| `mem` | Shows heap bounds and allocated and free byte counts. |
| `meminfo` | Shows 4 KiB PMM frame pool bounds, total/used/free frames, and kernel heap statistics. |
| `ps` | Lists kernel thread IDs, states, assigned `CPU` (`-` when not running), and names. |
| `blkinfo` | Shows the attached `virtio-blk` slot, MMIO base address, sector count, and capacity. |
| `vmstat` | Shows availability and metrics for VirtIO-Blk, VirtIO-RNG, VirtIO-Net, VirtIO-Console, and VirtIO-Balloon at `aegis>`. |
| `balloon [status\|inflate <pages>\|deflate <pages>]` | Reports inflated and host target page counts and reclaimed KiB at `aegis>`. Defaults to `status` and clamps inflate and deflate requests to 1–256 pages. |
| `netinfo` | Shows VirtIO-Net status, MAC address, guest IPv4 prefix, and gateway. Also available at `sh>`. |
| `ping [ip] [N]` | Sends ICMP echo requests from `aegis>`. Defaults to `10.0.2.2` and 3 requests, with `N` clamped to 1–8. |
| `rand [N]` | Prints 64-bit entropy words in hexadecimal. Defaults to 4 and clamps `N` to 1–16. Also available at `sh>`. |
| `fsinfo` | Shows AegisFS sector usage and file counts. Also available at `sh>`. |
| `ls [path]` | Lists immediate children at `aegis>`. At `sh>`, `ls` lists the current directory and `ls.elf [path]` can list another directory with `<DIR>` labels. |
| `mkdir <path>` | Creates a directory at `aegis>`. Use `mkdir.elf <dir>...` at `sh>`. |
| `rmdir <path>` | Removes an empty directory at `aegis>`. Use `rmdir.elf <dir>...` at `sh>`. |
| `mv <old> <new>` | Moves or renames a file or directory at `aegis>`. Use `mv.elf <old> <new>` at `sh>`. |
| `cd [path]` | Changes the working directory of `sh>`. An omitted path selects `/`. |
| `pwd` | Prints the absolute working directory of `sh>`. |
| `cat <file>` | Prints the contents of an AegisFS file. Also available at `sh>`. |
| `touch <file>` | Creates an empty file if it is missing. Also available at `sh>`. |
| `write <file> <text>` | Creates a file or replaces its contents with the given text. Also available at `sh>`. |
| `append <file> <text>` | Appends text to a file and creates it if it is missing. Also available at `sh>`. |
| `rm <file>` | Removes an AegisFS file. Also available at `sh>`. |
| `exec <file> [&]` | Loads and runs an `EL0` ELF64 binary from AegisFS. Append `&` to spawn in the background and return immediately with its PID. |
| `exec sh.elf` | Opens the interactive `EL0` shell at `sh>`. |
| `pid` | Prints `[sh] pid=<pid>` from `sh>`. |
| `ps.elf` | Lists active EL0 processes with PID, parent PID, state, memory in KiB, and executable name. |
| `sleep.elf <duration>[ms\|s]` | Sleeps for a positive integer duration. A bare number or `ms` suffix specifies milliseconds, and `s` specifies seconds. |
| `jobs` | Lists active background jobs by PID from `sh>`. |
| `wait [pid]` | Waits for the specified background job or for every tracked job and reports each exit status. |
| `free.elf` | Prints physical memory usage, online CPU count, and uptime from `sh>`. |
| `vmstat.elf [--balloon-test]` | Shows VirtIO status and console and balloon counters from `sh>`. The optional test starts with an empty balloon, inflates and deflates four pages, and verifies that the balloon is empty again. |
| `memtest.elf` | Verifies dynamic mapping, unmapping, permission changes, and recovery from a child data abort with status `-139`. Prints `[memtest] ok` on success. |
| `ping.elf [ip] [N]` | Sends ICMP echo requests from `sh>` with the same defaults as the kernel `ping` command. Exits successfully if any reply arrives. |
| `kill <pid> [sig]` | Signals an active EL0 process from `sh>`. The default signal is `9` (SIGKILL). Use `2` for SIGINT. |
| `exec-stress [N]` | Spawns `N` (default `4`, clamped to `1..=8`) concurrent `hello.elf` `EL0` processes across all 4 SMP cores, awaits all via `wait_pid`, and reports completion counts. |
| `trace <on\|off>` | Enables or disables timer and scheduler logging. Run `trace` to show the current settings. |
| `brk` | Executes `BRK #0` to demonstrate synchronous exception handling and returns to the prompt. |
| `clear` | Clears the terminal and moves the cursor home using ANSI escape sequences. |
| `reboot` | Restarts the guest via PSCI `SYSTEM_RESET`. |
| `halt` | Powers off the guest via PSCI `SYSTEM_OFF`. |

At `sh>`, use `help` to list built-ins and syntax. Run ELF files with whitespace-delimited arguments, or use `run <file> [args ...]` to also show the child's exit status. Press Ctrl-C to interrupt the foreground child and return to the prompt. `pipetest` checks a pipe round trip and EOF. An omitted exit code defaults to `0`.

Use `|` to connect stages, `<` to read from a file, `>` to create or truncate an output file, and `>>` to append. Built-ins and ELF programs can share a pipeline. `cat` reads standard input when the pipeline or a redirection supplies it. Pipeline length depends on the available kernel process and scheduler slots.

Append a separate `&` token to run a command or pipeline in the background. The shell prints `[bg] pid=<pid>` and returns to the prompt. A pipeline uses its final stage's PID as the job ID and reports that stage's status after all stages finish. Background standard input starts at EOF unless redirected. The shell reports completed jobs as `[done] pid=<pid> status=<status>`. On `exit` it reaps finished jobs and leaves running jobs active. The kernel's current Ctrl-C routing can signal a background child while the shell is idle.

```text
sh> ls.elf
sh> ps.elf
sh> sleep.elf 1s &
sh> jobs
sh> wait
sh> echo.elf alpha beta gamma | wc.elf
1 3 17
sh> cat.elf motd.txt | wc.elf > wc.out
sh> wc.elf < motd.txt
1 3 18
sh> echo first > notes.txt
sh> echo second >> notes.txt
sh> rand 2
```
