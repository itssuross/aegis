# Changelog

Aegis release history in reverse chronological order.

## [1.0.0] - 2026-12-05

### Added

- Adopted the MIT license and added architecture, syscall, and build guides, contributor and security policies, a code of conduct, and GitHub contribution templates.
- Added a release ELF for QEMU `virt` and documented how to boot it with the AegisFS image.

### Changed

- Finalized the kernel boot banner, `info` output, package metadata, and README for the archival release.
- Updated the QEMU regression suite to verify the final version alongside the kernel and EL0 behavior.

## [0.15.0] - 2026-12-05

### Added

- VirtIO-Balloon inflates and deflates batches of PMM frames across SMP, with current and host target page counts.
- VirtIO-Console uses batched DMA and preposted receive buffers. The kernel sends a boot banner and exposes byte and batch counters.
- Added `balloon` and `vmstat` in the kernel shell and `SYS_VMSTAT`, `SYS_BALLOON`, and `vmstat.elf` in EL0.

## [0.14.0] - 2026-12-05

### Added

- Hierarchical AegisFS directories and normalization of absolute and relative paths, including `.` and `..`. Spawned children inherit the parent's working directory.
- Added directory and working-directory syscalls, `mkdir.elf`, `rmdir.elf`, `mv.elf`, path-aware `ls.elf`, and `cd` and `pwd` in `sh.elf`.

## [0.13.0] - 2026-12-02

### Added

- Added nanosecond monotonic timestamps, interruptible deadline sleeps, and process-state queries through `SYS_CLOCK_GETTIME`, `SYS_NANOSLEEP`, and `SYS_PROCINFO`.
- Added `sleep.elf`, `ps.elf`, and `sh.elf` background jobs with `&`, `jobs`, and `wait`.

## [0.12.0] - 2026-12-01

### Added

- Enabled FP/SIMD on the bootstrap and secondary cores. Context switches and exception frames preserve `q0`–`q31`, `FPCR`, and `FPSR`.
- Added `SYS_MPROTECT` and recoverable EL0 instruction and data aborts. The parent observes SIGSEGV status `-139`, and the kernel reclaims the faulting process's frames.

### Changed

- Migrated the toolchain from nightly to stable Rust.

## [0.11.0] - 2026-12-01

### Added

- Added an SMP-safe VirtIO-Net driver with split RX and TX queues and a zero-allocation Ethernet II, ARP, IPv4, ICMP, and UDP stack.
- Added kernel and EL0 network diagnostics, `ping.elf`, and UDP send and receive syscalls. The QEMU runner enables user-mode networking.

## [0.10.0] - 2026-11-30

### Added

- Added dynamic EL0 page allocation and reclamation through `SYS_MMAP` and `SYS_MUNMAP`, with `memtest.elf` to exercise the mapping lifecycle.
- Added `SYS_GETPID`, the `pid` shell built-in, and system telemetry for `free.elf` through `SYS_SYSINFO`.

## [0.9.0] - 2026-11-29

### Added

- Initialized `argc` and `argv` at process entry and forwarded arguments through `SYS_SPAWN`.
- Added `SYS_KILL` with SIGINT and SIGKILL, Ctrl-C delivery to the foreground process, and interruptible pipe waits.
- Added `SYS_READDIR` and bundled standalone `echo.elf`, `cat.elf`, and `ls.elf`.

## [0.8.0] - 2026-11-29

### Added

- Added reference-counted pipe endpoints, descriptor inheritance, and `dup2` to support `sh.elf` pipelines and file redirection.
- Added `wc.elf` and VirtIO-RNG entropy through `SYS_GETRANDOM` and the `rand` shell command.

## [0.7.0] - 2026-11-28

### Added

- Added persistent, writable AegisFS on a 256 KiB VirtIO block image, with contiguous extents and SMP-safe sector writes.
- Added EL0 file creation, truncation, append, and unlink, along with shell commands to manage files and regression coverage for cross-boot persistence.

## [0.6.0] - 2026-11-28

### Changed

- Moved the kernel to `TTBR1_EL1` at `0xFFFF_FF80_4008_0000` and routed RAM and MMIO access through higher-half aliases.
- Removed the temporary boot identity map after SMP bring-up and switched EL0 processes to lower-half-only `TTBR0_EL1` tables. VirtIO DMA and PSCI still receive physical addresses.

### Fixed

- Rejected kernel-range and overflowing EL0 syscall buffers before hardware translation probes.

## [0.5.0] - 2026-11-27

### Added

- Added per-process file descriptor tables, bounded IPC pipes, spawn and wait syscalls, and writable-buffer probes with `AT S1E0W`.
- Bundled the interactive EL0 `sh.elf` shell and added QEMU coverage for userspace I/O, pipes, and frame reclamation.

## [0.4.0] - 2026-11-27

### Added

- Added the 4 KiB physical frame allocator, three-level page tables, 16-bit ASIDs, and per-task `TTBR0_EL1` switching.
- Enabled concurrent EL0 processes, background kernel-shell execution, `exec-stress`, and automated QEMU checks for SMP and PMM reclamation.

## [0.3.0] - 2026-11-27

### Added

- Brought up four Cortex-A72 cores via PSCI `CPU_ON`, with `TPIDR_EL1` per-core state, banked GICv2 interfaces, and per-core 100 Hz timers.
- Added SMP preemptive scheduling, `cpuinfo`, and serialized UART output across cores.

## [0.2.0] - 2026-11-26

### Added

- Added the VirtIO-MMIO v2 transport, a block driver, and a read-only ustar filesystem.
- Added a static ELF64 loader, EL0 execution and syscall dispatch, and a bundled `hello.elf` demo.
- Added IRQ-safe locking, UART wait queues, and 100 Hz timer-driven sleeps.

## [0.1.0] - 2026-11-25

### Added

- Booted on QEMU `virt` at EL1 with a PL011 console, GICv2 interrupt handling, and the architectural physical timer.
- Enabled MMU and caches using an identity map and introduced a coalescing heap, preemptive kernel threads, and an interactive shell with PSCI power controls.

[1.0.0]: https://github.com/itssuross/aegis/compare/v0.15.0...v1.0.0
[0.15.0]: https://github.com/itssuross/aegis/compare/v0.14.0...v0.15.0
[0.14.0]: https://github.com/itssuross/aegis/compare/v0.13.0...v0.14.0
[0.13.0]: https://github.com/itssuross/aegis/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/itssuross/aegis/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/itssuross/aegis/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/itssuross/aegis/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/itssuross/aegis/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/itssuross/aegis/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/itssuross/aegis/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/itssuross/aegis/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/itssuross/aegis/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/itssuross/aegis/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/itssuross/aegis/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/itssuross/aegis/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/itssuross/aegis/releases/tag/v0.1.0
