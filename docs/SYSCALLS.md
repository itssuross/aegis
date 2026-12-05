# Aegis v0.15.0 EL0 syscall ABI

Execute `svc #0` from AArch64 EL0 with the syscall number in `x8`. Pass arguments in `x0` through `x4` as listed below. The dispatcher writes the signed 64-bit result back to `x0`. Errors are returned as negative errno values. `SYS_WAITPID` can also return a negative child exit status in the same register. Unassigned syscall numbers, including `0–56`, `58–62`, `65–92`, `94–123`, and `125–199`, return `-38` (`ENOSYS`). [Dispatcher](../src/exceptions.rs)

## Pointer validation and fault handling

`user_ptr_readable` and `user_ptr_writable` reject buffers whose base or saturated exclusive end (`ptr.saturating_add(len)`) is at or above `0x0000_0080_0000_0000`. A zero-length buffer below that limit requires no translation probe. A nonempty buffer requires a nonzero base and a successful probe on every spanned 4 KiB page under the active `TTBR0_EL1`. Reads use `AT S1E0R` and writes use `AT S1E0W`. Local IRQs stay masked across the probes and `PAR_EL1` bit 0 indicates a fault. The dispatcher checks the effective lengths for calls that cap their transfers. Invalid user memory returns `-14` (`EFAULT`). Invalid arguments, such as malformed UTF-8 paths or unknown protection bits, return `-22` (`EINVAL`). [Pointer checks and argument decoding](../src/exceptions.rs)

An EL0 instruction or data abort ends the faulting process with SIGSEGV (`11`), which its parent observes as status `-139`. The kernel restores the empty kernel `TTBR0_EL1`, closes descriptors, and reclaims the address space. A faulty syscall buffer rejected by a probe returns `EFAULT` to the caller. [Abort dispatch](../src/exceptions.rs), [process teardown](../src/user.rs)

## System calls

Output buffers and argument registers are specified below. A pointer argument may return `EFAULT` under the validation rules above. The dispatcher leaves unused argument registers unspecified by this interface. [Syscall dispatch](../src/exceptions.rs), [syscall implementations](../src/user.rs)

| `x8` | System call | Argument registers | Return and effect |
| ---: | --- | --- | --- |
| 57 | `SYS_CLOSE` | `x0=fd` | `0` after closing the descriptor, or negative errno such as `EBADF`. |
| 63 | `SYS_READ` | `x0=fd`, `x1=buf_ptr`, `x2=len` | Bytes read into the buffer, up to 4096 bytes per call, or negative errno. Reads from console input, a file, or a pipe. Returns `0` for file or pipe EOF or a valid zero-length read. |
| 64 | `SYS_WRITE` | `x0=fd`, `x1=buf_ptr`, `x2=len` | Bytes written to console output, a writable file, or a pipe, or negative errno. A pipe write can be short. |
| 93 | `SYS_EXIT` | `x0=code` | Terminates the process with the low 32 bits interpreted as a signed exit code. No return to the caller. |
| 124 | `SYS_SCHED_YIELD` | — | Yields to the scheduler and returns `0` on resumption. |
| 200 | `SYS_SLEEP_MS` | `x0=ms` | Sleeps against the scheduler's millisecond clock. The dispatcher produces `0` and delivers any pending terminating signal before returning to EL0. |
| 201 | `SYS_OPEN` | `x0=path_ptr`, `x1=path_len`, `x2=flags` | New descriptor for an AegisFS file, or negative errno. See open flags below. |
| 202 | `SYS_PIPE` | `x0=pair_ptr` | `0` and two `u32` descriptors in read-end, write-end order. `EMFILE` means insufficient free descriptor slots and `ENFILE` means the pipe pool is exhausted. |
| 203 | `SYS_SPAWN` | `x0=path_ptr`, `x1=path_len`, `x2=argv_ptr`, `x3=argc` | Child PID or negative errno. The ELF child inherits descriptors and the working directory. See the argument layout below. |
| 204 | `SYS_WAITPID` | `x0=pid` | Waits for and consumes the exit status of a specific child. The result is the child's signed status, or negative errno such as `ECHILD` if the PID has no waitable status for the caller. Signal statuses are `-128 - sig`. |
| 205 | `SYS_UPTIME_MS` | — | Tick-based uptime in milliseconds. |
| 206 | `SYS_UNLINK` | `x0=path_ptr`, `x1=path_len` | `0` after removing an AegisFS file, or negative errno. |
| 207 | `SYS_FSINFO` | `x0=stats_ptr` | `0` and five `u32` filesystem counters, detailed below. |
| 208 | `SYS_DUP2` | `x0=oldfd`, `x1=newfd` | `newfd` after cloning `oldfd`, closing an occupied destination if the slots differ. Returns `EBADF` for invalid descriptors or a closed source. |
| 209 | `SYS_GETRANDOM` | `x0=buf_ptr`, `x1=len` | Bytes filled from VirtIO-RNG, capped at 256. `ENODEV` means unavailable and `EIO` means an entropy request failed. |
| 210 | `SYS_KILL` | `x0=pid`, `x1=sig` | `0` after queuing SIGINT (`2`) or SIGKILL (`9`). `EINVAL` means an unsupported signal and `ESRCH` means an inactive PID. |
| 211 | `SYS_READDIR` | `x0=index`, `x1=name_ptr`, `x2=name_cap`, `x3=size_out_ptr` | Enumerates immediate children of the current directory by zero-based index. On a positive result it writes that many basename bytes without a NUL and a separate `usize` size in bytes. `0` means end, and `ERANGE` means insufficient name capacity. |
| 212 | `SYS_MMAP` | `x0=addr_hint`, `x1=len`, `x2=prot` | Base address of a zero-filled dynamic mapping, or negative errno. A zero hint selects the first available range. A valid nonzero hint is preferred when the range fits and is free, with a first-fit fallback. `ENOMEM` covers allocation or mapping-capacity exhaustion. |
| 213 | `SYS_MUNMAP` | `x0=addr`, `x1=len` | `0` after unmapping a fully mapped dynamic range and releasing its frames. `EINVAL` covers invalid or incompletely mapped ranges. |
| 214 | `SYS_GETPID` | — | The caller's PID, or `ESRCH` if there is no current process record. |
| 215 | `SYS_SYSINFO` | `x0=info_ptr` | `0` and a `SysInfo` record with uptime, PMM frame counts, and online CPUs. |
| 216 | `SYS_NETINFO` | `x0=info_ptr` | `0` and a `NetInfo` record with device availability, MAC, and guest IPv4 configuration. |
| 217 | `SYS_PING` | `x0=dst_ip_be`, `x1=seq`, `x2=timeout_ms` | ICMP echo round-trip time in milliseconds, `ENODEV` if networking is unavailable, or `ETIMEDOUT` if the operation fails. The timeout is clamped to 1–5000 ms and `seq` is a `u16`. |
| 218 | `SYS_UDP_SENDTO` | `x0=dst_ip_be`, `x1=src_port`, `x2=dst_port`, `x3=buf_ptr`, `x4=len` | Payload bytes sent, capped at 512, or `ENODEV` or `EINVAL` on network failure. Ports are `u16` values. |
| 219 | `SYS_UDP_RECVFROM` | `x0=local_port`, `x1=buf_ptr`, `x2=cap`, `x3=meta_ptr` | Polls the network and dequeues one datagram for the `u16` port. Returns the copied byte count, capped at 512, or `ENODEV` if networking is unavailable. `0` also represents an empty queue for that port. Optional nonzero `meta_ptr` receives source metadata when a datagram is dequeued. |
| 220 | `SYS_MPROTECT` | `x0=addr`, `x1=len`, `x2=prot` | `0` after updating a fully mapped dynamic range. `EINVAL` covers invalid ranges or flags. |
| 221 | `SYS_NANOSLEEP` | `x0=req_ptr` | Reads a relative `TimeSpec` and returns `0` on deadline completion. `tv_nsec >= 1_000_000_000` returns `EINVAL` and the duration is capped at 60 seconds. The scheduler can interrupt the sleep. A pending terminating signal ends the process before it resumes EL0. |
| 222 | `SYS_CLOCK_GETTIME` | `x0=time_ptr` | `0` and monotonic uptime as a `TimeSpec`. |
| 223 | `SYS_PROCINFO` | `x0=index`, `x1=info_ptr` | `1` and a `ProcInfo` record for the zero-based active process index, or `0` at the end. |
| 224 | `SYS_MKDIR` | `x0=path_ptr`, `x1=path_len` | `0` after creating a directory under an existing parent, or negative errno. |
| 225 | `SYS_RMDIR` | `x0=path_ptr`, `x1=path_len` | `0` after removing an empty directory, or negative errno such as `ENOTEMPTY`. |
| 226 | `SYS_RENAME` | `x0=old_ptr`, `x1=old_len`, `x2=new_ptr`, `x3=new_len` | `0` after moving a file or directory, or negative errno. A different destination must be unused and its parent must exist. |
| 227 | `SYS_CHDIR` | `x0=path_ptr`, `x1=path_len` | `0` after changing the caller's working directory. `ENOENT` means a missing target and `ENOTDIR` means the target is a file. |
| 228 | `SYS_GETCWD` | `x0=buf_ptr`, `x1=cap` | Bytes written to the buffer for the absolute path without a NUL, or `ERANGE` if the buffer is too small. |
| 229 | `SYS_VMSTAT` | `x0=out_ptr` | `0` and a `VmStat` record with VirtIO availability and counters. |
| 230 | `SYS_BALLOON` | `x0=op`, `x1=pages` | Op `0` returns current pages. Op `1` inflates and op `2` deflates, each taking 1–256 pages and returning the number changed, which can be short or zero. Returns `ENODEV` for unavailable hardware and `EINVAL` for invalid operations or counts. The dispatcher maps an inflate driver error to `ENOMEM` and a deflate driver error to `EINVAL`. |

## ABI structures and arrays

The following structures use Rust `#[repr(C)]` on this little-endian AArch64 target. Offsets, sizes, and alignments are in bytes. The dispatcher uses unaligned accesses for the fixed-format records. [ABI declarations](../src/user.rs), [dispatcher](../src/exceptions.rs)

| Structure | Size | Alignment | Fields by byte offset |
| --- | ---: | ---: | --- |
| `SysInfo` | 40 | 8 | `0 uptime_ms: u64`, `8 total_frames: u64`, `16 free_frames: u64`, `24 used_frames: u64`, `32 online_cpus: u64` |
| `NetInfo` | 20 | 1 | `0 available: u8`, `1 mac: [u8; 6]`, `7 _pad: u8`, `8 ip: [u8; 4]`, `12 netmask: [u8; 4]`, `16 gateway: [u8; 4]` |
| `TimeSpec` | 16 | 8 | `0 tv_sec: u64`, `8 tv_nsec: u64` |
| `ProcInfo` | 64 | 4 | `0 pid: u32`, `4 ppid: u32`, `8 state: u32`, `12 pages: u32`, `16 name_len: u32`, `20 name: [u8; 44]` |
| `VmStat` | 48 | 8 | `0 blk_available: u8`, `1 rng_available: u8`, `2 net_available: u8`, `3 console_available: u8`, `4 balloon_available: u8`, `5 _pad: [u8; 3]`, `8 console_tx_bytes: u64`, `16 console_tx_batches: u64`, `24 console_rx_bytes: u64`, `32 balloon_inflated_pages: u64`, `40 balloon_target_pages: u32`, `44 _pad2: u32` |

Availability flags use `0` and `1`. `ProcInfo.ppid` is zero for a kernel-launched process with no EL0 parent. `state` values are `1` running, `2` ready, and `3` blocked. `pages` counts ELF, stack, and dynamic pages. `name_len` is the byte count in the executable name field. [Record population](../src/user.rs)

The v0.15.0 syscall ABI defines five C-layout records. File metadata is exposed through `SYS_READDIR`'s two output buffers and `SYS_FSINFO`'s counter array. There is no `Stat` syscall record. AegisFS's internal `DirEntry` is serialized to disk in its own [directory entry format](ARCHITECTURE.md#persistent-filesystem-and-ipc). [Directory enumeration and counters](../src/exceptions.rs), [on-disk encoding](../src/fs.rs)

| Interface | Buffer layout |
| --- | --- |
| `SYS_PIPE` | 8 bytes, `[u32; 2]` at offsets 0 and 4 for the read and write descriptors. |
| `SYS_FSINFO` | 20 bytes, `[u32; 5]` at offsets 0, 4, 8, 12, and 16 for total, used, and free sectors, then active and maximum directory entries. Active entries include files and directories. |
| `SYS_READDIR` | A byte buffer for the basename and a separate 8-byte `usize` for size. Directories have a zero size. |
| `SYS_UDP_RECVFROM` | Optional 8 bytes, `[u32; 2]` at offsets 0 and 4 for source IPv4 and source port. IPv4 values in these metadata and in destination arguments are numeric `u32::from_be_bytes(octets)` values. |

## Paths, flags, and program entry

Paths are length-delimited UTF-8. The kernel resolves relative paths from the current directory and absolute paths from `/`. The normalized root-relative path is at most 47 bytes. Outside the root directory, `SYS_SPAWN` can fall back to the root for a bare executable name when the local executable is missing or its resolved path is too long. [Path decoding](../src/exceptions.rs), [path normalization](../src/fs.rs), [spawn resolution](../src/user.rs)

`SYS_OPEN` takes a `u32` flags value. Access modes are `O_RDONLY = 0`, `O_WRONLY = 1`, and `O_RDWR = 2`. Combine these with `O_CREAT = 0x40` to create a missing file, `O_TRUNC = 0x200` to truncate with write access, or `O_APPEND = 0x400` to write at the current end. A successful file read or write updates that descriptor's byte offset. `SYS_DUP2` and spawn copy the current offset for file descriptors. [Descriptor flags and cloning](../src/fd.rs), [file syscalls](../src/user.rs)

Dynamic memory calls take a nonzero byte length rounded up to 4 KiB and operate within `0x0100_0000..0x1000_0000`. Start addresses and nonzero hints must be 4 KiB aligned. `SYS_MMAP` and `SYS_MPROTECT` take `PROT_READ = 1`, `PROT_WRITE = 2`, and `PROT_EXEC = 4`, with `PROT_NONE = 0` disabling access. The PTE access bits allow reading on accessible mappings, including write-only or execute-only requests. Dynamic write and execute permissions are independently selectable. [Range validation](../src/user.rs), [permission encoding](../src/mmu.rs)

`SYS_SPAWN` reads an array of `argc` pairs of `usize` values, `(ptr, len)`, with a stride of 16 bytes. Each pair addresses one length-delimited UTF-8 argument. If `argv_ptr` or `argc` is zero, the child gets one argument containing the supplied path. The limit is 16 arguments and 1024 bytes for the strings, NUL terminators, and pointer array including its terminator. Oversized payloads return `E2BIG`. At ELF entry, `x0` holds `argc`, `x1` points to an 8-byte-aligned array of NUL-terminated string pointers followed by a null pointer, and `SP_EL0` is 16-byte aligned. [Spawn argument decoding](../src/exceptions.rs), [initial user stack](../src/user.rs), [EL0 entry](../src/exceptions.S)

## Errno values

| Value | Name | Value | Name |
| ---: | --- | ---: | --- |
| -2 | `ENOENT` | -3 | `ESRCH` |
| -4 | `EINTR` | -5 | `EIO` |
| -7 | `E2BIG` | -8 | `ENOEXEC` |
| -9 | `EBADF` | -10 | `ECHILD` |
| -11 | `EAGAIN` | -12 | `ENOMEM` |
| -14 | `EFAULT` | -17 | `EEXIST` |
| -19 | `ENODEV` | -20 | `ENOTDIR` |
| -21 | `EISDIR` | -22 | `EINVAL` |
| -23 | `ENFILE` | -24 | `EMFILE` |
| -28 | `ENOSPC` | -32 | `EPIPE` |
| -34 | `ERANGE` | -36 | `ENAMETOOLONG` |
| -38 | `ENOSYS` | -39 | `ENOTEMPTY` |
| -110 | `ETIMEDOUT` | | |

[Exception errno](../src/exceptions.rs), [process errno](../src/user.rs), [descriptor errno](../src/fd.rs), [pipe errno](../src/pipe.rs)
