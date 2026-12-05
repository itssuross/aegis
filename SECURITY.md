# Security policy

## Isolation model

Aegis is an educational bare-metal AArch64 kernel for QEMU `virt`. The kernel runs at EL1 and applications run at EL0. Each process has its own lower-half `TTBR0_EL1` with a 16-bit ASID. The shared higher-half `TTBR1_EL1` holds the privileged kernel, RAM direct map, and MMIO. Kernel threads use an empty lower-half table. [Translation setup](src/mmu.rs), [process address spaces](src/user.rs)

EL0 page descriptors set `PXN` to prevent privileged execution from user mappings and use `UXN` to disable EL0 execution on non-executable pages. The ELF loader enforces W^X at load time. The dynamic mapping ABI allows write and execute permissions to be selected independently, including simultaneously in v0.15.0. [Page permissions](src/mmu.rs), [ELF loader and dynamic mappings](src/user.rs)

The `SVC` dispatcher bounds-checks user buffers and probes every spanned 4 KiB page for EL0 read or write access before using them. An EL0 instruction or data abort terminates the process with status `-139` and releases its descriptors and address space. [Exception handling](src/exceptions.rs), [process teardown](src/user.rs), [syscall ABI](docs/SYSCALLS.md)

`SYS_GETRANDOM` receives entropy from the virtual hardware device VirtIO-RNG. In the supported QEMU setup, the host backend supplies that entropy. Device absence returns `ENODEV`. [VirtIO-RNG driver](src/rng.rs), [entropy syscall](src/user.rs)

## v1.0.0 archival policy

The public repository is scheduled to become read-only at v1.0.0. The archive preserves an educational and hobbyist kernel and its documentation for study. Security support and patch releases end with archival.
