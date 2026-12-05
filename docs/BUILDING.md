# Build and run Aegis v0.15.0

## Prerequisites

- Rustup with stable Rust 1.100.1 or later for this guide. The repository selects the moving `stable` channel, requests `llvm-tools-preview`, and targets `aarch64-unknown-none`. [Toolchain](../rust-toolchain.toml), [Cargo configuration](../.cargo/config.toml)
- `qemu-system-aarch64` on `PATH`. On macOS with Homebrew, install it with `brew install qemu`.
- A POSIX shell and standard command-line utilities. The runner packs the image with shell code, `dd`, and `wc`. The test harness uses shell utilities including `awk`, `grep`, `mktemp`, and `mkfifo`. Python 3 is optional for independent tooling around the image or logs. [Image runner](../scripts/run-qemu.sh), [test harness](../scripts/test-qemu.sh)

Run these commands from the repository root.

```sh
rustup target add --toolchain stable aarch64-unknown-none
rustc --version
qemu-system-aarch64 --version
cargo build
cargo build --release
```

Cargo links the freestanding kernel with `linker.ld`. With the default target directory, the debug ELF is `target/aarch64-unknown-none/debug/aegis` and the optimized ELF is `target/aarch64-unknown-none/release/aegis`. [Cargo configuration](../.cargo/config.toml), [linker script](../linker.ld)

## Boot QEMU

```sh
cargo run
cargo run --release
```

Either command builds the kernel profile and invokes the Cargo runner. For an existing build, call the same runner directly with a kernel path.

```sh
./scripts/run-qemu.sh target/aarch64-unknown-none/release/aegis
```

The runner fixes the machine and device options and forwards its arguments to QEMU after `-kernel`. Its default QEMU invocation is equivalent to the following command for a release build and an existing `disk.img`. [Runner](../scripts/run-qemu.sh)

```sh
qemu-system-aarch64 -M virt -cpu cortex-a72 -smp 4 -m 128M -nographic -serial mon:stdio \
  -global virtio-mmio.force-legacy=false \
  -drive file=disk.img,if=none,format=raw,cache=writethrough,id=hd0 \
  -device virtio-blk-device,drive=hd0 -device virtio-rng-device \
  -netdev user,id=net0 -device virtio-net-device,netdev=net0 \
  -device virtio-balloon-device \
  -device virtio-serial-device,id=aegis_serial,max_ports=1 \
  -chardev null,id=aegis_console \
  -device virtconsole,bus=aegis_serial.0,chardev=aegis_console \
  -kernel target/aarch64-unknown-none/release/aegis
```

This boots four Cortex-A72 cores and 128 MiB of RAM, uses MMIO v2 for VirtIO, gives VirtIO-Net QEMU user-mode networking, and attaches the interactive PL011 serial console to the terminal. VirtIO-Console uses a separate null chardev. Set `AEGIS_VIRTIO_CONSOLE_LOG` to a file path before invoking the runner to capture bytes sent to that chardev. [Runner flags](../scripts/run-qemu.sh)

## AegisFS image

The runner regenerates `disk.img` if it is missing, if its first eight bytes differ from `AEGISFS1`, or if the runner or any listed userspace source is newer. It compiles each userspace program with Rust 2024 for `aarch64-unknown-none`, links at `0x0040_0000` with `_start` as the entry point, and treats compiler warnings as errors. It stages a 256 KiB image with 512-byte sectors, then moves the completed image into place. [Image generation](../scripts/run-qemu.sh), [on-disk format](ARCHITECTURE.md#persistent-filesystem-and-ipc)

The seed files are `readme.txt`, `motd.txt`, and `hello.elf`, `sh.elf`, `wc.elf`, `echo.elf`, `cat.elf`, `ls.elf`, `free.elf`, `memtest.elf`, `ping.elf`, `ps.elf`, `sleep.elf`, `mkdir.elf`, `rmdir.elf`, `mv.elf`, and `vmstat.elf`. Guest changes persist when the same image is reused. A regenerated image starts from the seed files, so move aside an image you want to keep before rebuilding it. [Seed image packer](../scripts/run-qemu.sh)

## Interactive shells

Boot to `aegis>` for the EL1 kernel shell. Use `help`, `info`, `cpuinfo`, or `meminfo` for commands and diagnostics. Run `exec sh.elf` to enter the EL0 userspace shell at `sh>`. From there, run ELF utilities, use `cd` and `pwd`, and combine commands with pipes and file redirection. `exit` returns to the kernel shell, where `halt` powers off the guest. [Kernel shell](../src/shell.rs), [userspace shell](../user/sh.rs)

```text
aegis> exec sh.elf
sh> echo.elf alpha beta gamma | wc.elf
1 3 17
sh> exit
aegis> halt
```

## Regression verification

```sh
./scripts/test-qemu.sh
```

The harness builds both profiles, then runs two boots of the debug kernel with the same temporary disk image to verify persistence. It drives both prompts over a FIFO and checks four-core bring-up, higher-half telemetry, VirtIO devices, filesystem and directory operations, EL0 argument forwarding, pipes and redirection, foreground Ctrl-C and background jobs, memory protection and fault cleanup, and zero used PMM frames before the final halt. It separately captures the VirtIO-Console boot banner and checks the kernel and EL0 balloon operations. [Regression harness](../scripts/test-qemu.sh)

Success prints a `PASS:` summary. A failed assertion prints the associated serial log. On Apple Silicon macOS with 16 KiB host pages, the harness allows QEMU's specific balloon backing-page-size notice and rejects other warnings in QEMU or guest output. [Warning check and final assertions](../scripts/test-qemu.sh)
