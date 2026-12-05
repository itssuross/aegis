# Aegis v0.15.0 architecture

Aegis is a freestanding Rust 2024 and AArch64 assembly kernel for QEMU `virt`. The reference machine has four Cortex-A72 CPUs, 128 MiB of RAM, a GICv2 interrupt controller, and a PL011 serial console. The kernel runs at EL1 and loads static, little-endian AArch64 ELF64 programs at EL0.

## Boot and exception levels

QEMU loads the kernel at physical `0x4008_0000` and enters `_start` through the ELF's physical entry point. Core 0 is the bootstrap processor (BSP). If it starts at EL2, it selects AArch64 EL1 in `HCR_EL2.RW` and uses `eret` to enter EL1h with exceptions masked. An EL1 start goes directly to `el1_entry`. The BSP sets `CPACR_EL1.FPEN` to `0b11`, installs its boot stack, and clears `.bss` before enabling translation and the instruction and data caches. [Boot assembly](../src/boot.S), [linker script](../linker.ld), [MMU setup](../src/mmu.rs)

The boot `TTBR0_EL1` identity map covers the physical RAM block while the trampoline is executing there. The shared `TTBR1_EL1` uses L1 block descriptors for the higher-half aliases of physical `0x0000_0000..0x4000_0000` (Device-nGnRnE, execute-never) and `0x4000_0000..0x8000_0000` (normal cacheable memory, EL1 read/write and executable, EL0 inaccessible). Installed RAM occupies only the first 128 MiB of the second block. Boot code moves the stack and `VBAR_EL1` into their higher-half aliases before branching to `kmain` or `secondary_main`. APs replace the identity map with an empty `TTBR0_EL1` on arrival in Rust. The BSP does so once all four cores are online. [Boot assembly](../src/boot.S), [MMU setup](../src/mmu.rs), [kernel entry points](../src/main.rs)

| Region or constant | Value |
| --- | --- |
| `PHYS_OFFSET` | `0xFFFF_FF80_0000_0000` |
| Installed physical RAM | `0x4000_0000..0x4800_0000` |
| Linked kernel start | `0xFFFF_FF80_4008_0000` |
| GICv2 distributor and CPU interface, physical | `0x0800_0000` and `0x0801_0000` |
| PL011 UART0, physical | `0x0900_0000` |
| VirtIO-MMIO, physical | 32 slots at `0x0A00_0000` with stride `0x200` |

PMM addresses and page-table output addresses are physical. `phys_to_virt` adds `PHYS_OFFSET` before the kernel dereferences RAM frames or MMIO registers. `virt_to_phys` subtracts the offset from a direct-map address, including when supplying DMA addresses and the PSCI entry point. [Platform constants](../src/platform.rs)

## Physical and virtual memory

The linker reserves a 16 MiB kernel heap. The PMM takes the remaining page-aligned RAM from the physical address of `__heap_end` to `0x4800_0000`. An IRQ-safe lock protects its bitmap of 4 KiB frames. Allocations reserve physical frames and zero them through their higher-half aliases. The kernel heap uses an address-ordered free list and coalesces adjacent free blocks. [Linker script](../linker.ld), [PMM](../src/pmm.rs), [heap allocator](../src/allocator.rs)

Both translation ranges are 39 bits with 4 KiB granules (`T0SZ = T1SZ = 25`). A full four-level AArch64 walk includes L0–L3. This configuration starts at L1 and walks L1–L3, using VA bits `[38:30]`, `[29:21]`, and `[20:12]` respectively. Each process has an L1 root with subordinate tables allocated on demand. Its `TTBR0_EL1` contains the physical root and a 16-bit ASID in bits `[63:48]`. User PTEs are non-global, and kernel threads use the empty L1 table with ASID 0. [Page tables](../src/mmu.rs), [ASID allocation](../src/user.rs)

| EL0 region | Virtual addresses |
| --- | --- |
| ELF load area | `0x0040_0000..0x007F_E000` |
| Unmapped stack guard | `0x007F_E000..0x007F_F000` |
| Writable stack page | `0x007F_F000..0x0080_0000` |
| Dynamic mapping area | `0x0100_0000..0x1000_0000` |

The ELF loader enforces W^X by rejecting writable-plus-executable segments and overlapping segments whose combined page permissions violate W^X. Dynamic mappings can carry write and execute permissions together in v0.15.0. All EL0 leaf descriptors set `PXN`. They set `UXN` on non-executable pages, and access-permission bits select read-only or read/write access. `PROT_NONE` clears the access flag with hardware access-flag updates disabled. The dynamic region permits up to 64 mapped pages per process. [ELF loader and memory syscalls](../src/user.rs), [PTE permissions](../src/mmu.rs)

`protect_4k_asid` updates a leaf and broadcasts a page-and-ASID TLB invalidation. `unmap_4k_asid` clears the leaf, invalidates the translation, and detaches and frees empty L3 and L2 tables after an ASID flush. `munmap` returns the backing frames to the PMM. On normal exit, signal termination, or an EL0 instruction or data abort, the kernel switches the thread to the empty `TTBR0_EL1`, closes its descriptors, and drops its address space. Teardown frees dynamic, ELF, stack, and page-table frames and flushes the old ASID. The parent or background reaper joins the finished thread and reclaims its scheduler slot. [TLB operations and table cleanup](../src/mmu.rs), [process lifecycle](../src/user.rs), [exception dispatch](../src/exceptions.rs)

## SMP, interrupts, and scheduling

Core 0 starts cores 1–3 using 64-bit PSCI `CPU_ON` (`0xC400_0003`) over `hvc #0`, passing the physical address of `secondary_entry` and the target core ID as the context argument. Each AP enables FP/SIMD in `CPACR_EL1`, uses a dedicated 16 KiB boot stack, and installs the shared higher-half map and vectors. The BSP has a 64 KiB linker-reserved boot stack. `TPIDR_EL1` points to the current core's `CpuLocal`. [SMP startup](../src/smp.rs), [AP trampoline](../src/boot.S), [BSP stack](../linker.ld)

GICv2 routes UART0 IRQ 33 (SPI 1) to core 0 and handles the EL1 physical timer on IRQ 30 (PPI 14) on every core. The timers tick at 100 Hz and drive preemption and deadline wakeups. The scheduler selects ready threads round-robin, has one idle thread per core, and gives spawned threads 32 KiB kernel stacks. Deadline sleeps can be interrupted by signals. Millisecond deadlines use core 0's tick-based uptime and nanosecond deadlines use the architectural counter. The monotonic clock's units are nanoseconds, with timer-driven sleep wakeups checked at tick granularity. [GIC](../src/gic.rs), [timer](../src/timer.rs), [scheduler](../src/scheduler.rs)

`IrqSpinLock` masks local IRQs around protected state and synchronizes access across cores. The scheduler's own IRQ-masking lock precedes `WaitQueue` locks and stays held across `switch_context`. The incoming continuation releases it after the stack switch. The scheduler switches `TTBR0_EL1` when the incoming thread uses a different address space. [Synchronization](../src/sync.rs), [scheduler lock and handoff](../src/scheduler.rs)

Both the context switch and exception entry/return preserve all 32 NEON registers (`q0`–`q31`), `FPSR`, and `FPCR`. The assembly uses the following byte offsets in the 16-byte-aligned records. [Context switch](../src/context.S), [exception assembly](../src/exceptions.S), [trap frame declarations](../src/exceptions.rs)

| Record | Size | Integer state offsets | `q0`–`q31` | `FPSR` | `FPCR` |
| --- | ---: | --- | ---: | ---: | ---: |
| `CpuContext` | 640 | `x19`–`x30` at 0, SP at 96 | 112 | 624 | 632 |
| `TrapFrame` (EL1) | 800 | `x0`–`x30` at 0, `SP_EL0` at 248, `ELR_EL1` at 256, `SPSR_EL1` at 264 | 272 | 784 | 792 |
| `El0TrapFrame` | 800 | `x0`–`x30` at 0, `ELR_EL1` at 248, `SPSR_EL1` at 256, `SP_EL0` at 264 | 272 | 784 | 792 |

## Persistent filesystem and IPC

AegisFS mounts a 256 KiB volume on VirtIO-Blk with 512 sectors of 512 bytes each. Sector 0 contains the superblock, sectors 1–4 contain 32 directory records of 64 bytes each, and data starts at sector 5. File allocation uses contiguous extents in units of eight sectors, aligned relative to sector 5. Filesystem updates write data and directory entries back to the block device. [AegisFS implementation](../src/fs.rs)

| Record | Byte offsets and encoding |
| --- | --- |
| Superblock | `0..8` magic `AEGISFS1`, little-endian `u32` at 8 for sector count (512), at 12 for directory entries (32), and at 16 for the first data sector (5) |
| Directory entry | `0..48` zero-padded UTF-8 root-relative path, byte 48 active flag (0 or 1), byte 49 kind (`ENTRY_KIND_FILE = 0`, `ENTRY_KIND_DIR = 1`), bytes 50–51 zero, little-endian `u32` at 52 for the extent's first sector, at 56 for byte length, and at 60 for capacity in sectors |

The root directory is implicit. Directory entries have zero extent fields, and existing flat root files keep their original on-disk encoding. Paths collapse repeated separators, skip `.` and resolve `..` up to root. The stored root-relative path can contain at most 47 UTF-8 bytes. Kernel-launched processes start at `/` and spawned children inherit their parent's `cwd`. Moving a directory also rewrites its descendants' stored paths. [Path and directory handling](../src/fs.rs), [process working directories](../src/user.rs)

Each `FdTable` has 16 slots. Standard input, output, and error begin at descriptors 0, 1, and 2 for kernel-launched processes. Spawn clones the parent's table. File descriptors copy their flags and byte offsets, while pipe descriptors gain references to the shared endpoints. `dup2` clones an open descriptor into a selected slot and closes the previous occupant when the slots differ. Pipes use IRQ-safe 1024-byte rings and wait queues. Readers see EOF once the last writer has closed and the buffer is empty. Writers get `EPIPE` once the last reader has closed. [Descriptor table](../src/fd.rs), [pipe implementation](../src/pipe.rs)

## VirtIO and networking

The drivers discover VirtIO-MMIO v2 devices by checking the MMIO magic, version, and device ID. Split virtqueues use a descriptor table and separate available and used rings. The driver publishes descriptors and an available index before notifying the device, then polls completions through the used ring. The drivers use physical DMA addresses, memory barriers for publication and completion ordering, and IRQ-safe locking to coordinate access across cores. [Transport](../src/virtio.rs), [platform constants](../src/platform.rs)

| Device | ID | Queues and behavior |
| --- | ---: | --- |
| [VirtIO-Net](../src/net_dev.rs) | 1 | RX queue 0 and TX queue 1, each 16 entries, with preallocated 2048-byte buffers including a 12-byte VirtIO header |
| [VirtIO-Blk](../src/blk.rs) | 2 | Queue 0, 16 entries, serialized `VIRTIO_BLK_T_IN` (0) and `VIRTIO_BLK_T_OUT` (1) requests for 512-byte sectors |
| [VirtIO-Console](../src/console_dev.rs) | 3 | Port 0 RX queue 0 and TX queue 1, each 16 entries, with eight preposted 512-byte RX buffers and one descriptor per TX batch. Tracks TX bytes and batches and RX bytes. |
| [VirtIO-RNG](../src/rng.rs) | 4 | Queue 0 with one entry. Serializes device writes into a 64-byte entropy buffer. |
| [VirtIO-Balloon](../src/balloon.rs) | 5 | Inflate queue 0 and deflate queue 1, each 16 entries. Batches 4 KiB page frame numbers and reserves up to 1024 PMM frames (4 MiB). Deflation frees frames after device acknowledgement. |

PL011 carries the interactive serial shell and standard console descriptors. VirtIO-Console sends the boot banner as a DMA batch when available. VirtIO-Balloon records its current size and reads the host target. These devices and their counters are visible from the kernel shell and `SYS_VMSTAT`. [Kernel initialization](../src/main.rs), [console descriptor handling](../src/user.rs), [system call reference](SYSCALLS.md)

The network stack uses fixed storage for Ethernet II, ARP, IPv4, ICMP echo, and UDP. The guest address is `10.0.2.15/24` with gateway `10.0.2.2`. ARP resolves destinations on the local subnet and the gateway for other destinations. IPv4 reception accepts a 20-byte header and unfragmented packets addressed to the guest. ICMP handles echo requests and replies, and UDP queues up to four datagrams with payloads of up to 512 bytes. RX is polled from the idle loop on core 0 and during network operations. [Protocol implementation](../src/net.rs), [idle loop](../src/main.rs)
