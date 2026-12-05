use core::arch::asm;
use core::net::Ipv4Addr;
use core::sync::atomic::Ordering;

use crate::fs;
use crate::{balloon, blk, console_dev, rng};
use crate::{kprint, kprintln};
use crate::{net, net_dev};

const LINE_BUF_LEN: usize = 128;
const KIB_PER_PAGE: usize = crate::platform::PAGE_SIZE / 1024;
const VIRTIO_RNG_DEVICE_ID: u32 = 4;

const PSCI_SYSTEM_OFF: u64 = 0x8400_0008;
const PSCI_SYSTEM_RESET: u64 = 0x8400_0009;

unsafe extern "C" {
    static __kernel_virt_start: u8;
    static __heap_start: u8;
    static __heap_end: u8;
}

#[inline]
fn read_current_el() -> u64 {
    let el: u64;
    // SAFETY: `CurrentEL` is readable at EL1.
    unsafe {
        asm!("mrs {}, CurrentEL", out(reg) el, options(nomem, nostack, preserves_flags));
    }
    (el >> 2) & 0b11
}

#[inline]
fn read_midr_el1() -> u64 {
    let midr: u64;
    // SAFETY: `MIDR_EL1` is readable at EL1.
    unsafe {
        asm!("mrs {}, midr_el1", out(reg) midr, options(nomem, nostack, preserves_flags));
    }
    midr
}

fn psci_call(function_id: u64) -> ! {
    // SAFETY: Callers pass a PSCI system function ID supported by QEMU's HVC conduit.
    unsafe {
        asm!(
            "hvc #0",
            inout("x0") function_id => _,
            lateout("x1") _,
            lateout("x2") _,
            lateout("x3") _,
            options(nomem, nostack),
        );
    }
    loop {
        unsafe {
            asm!("wfe", options(nomem, nostack, preserves_flags));
        }
    }
}

fn canonical_path<'a>(path: &str, out: &'a mut [u8; 48]) -> Result<&'a str, &'static str> {
    let len = fs::normalize_path("/", path, out)?;
    Ok(core::str::from_utf8(&out[..len]).unwrap())
}

fn device_status(available: bool) -> &'static str {
    if available { "active" } else { "unavailable" }
}

fn print_balloon_stats() {
    let (available, inflated, target) = balloon::stats();
    kprintln!("virtio-balloon: {}", device_status(available));
    if available {
        kprintln!("  inflated: {} pages", inflated);
        kprintln!("  target: {} pages", target);
        kprintln!("  reclaimed: {} KiB", inflated * KIB_PER_PAGE);
    }
}

fn print_vmstat() {
    let disk = blk::info();
    kprintln!("virtio-blk: {}", device_status(disk.is_some()));
    if let Some((_, _, sectors)) = disk {
        kprintln!(
            "  capacity: {} sectors ({} B each)",
            sectors,
            blk::SECTOR_SIZE
        );
    }
    let rng_up = rng::is_available();
    kprintln!("virtio-rng: {}", device_status(rng_up));
    if rng_up && let Some((slot, base)) = crate::virtio::find_device(VIRTIO_RNG_DEVICE_ID) {
        kprintln!("  slot: {}, MMIO: {:#010x}", slot, base);
    }

    let network_up = net_dev::is_available();
    kprintln!("virtio-net: {}", device_status(network_up));
    if network_up {
        let [a, b, c, d, e, f] = net_dev::mac_addr();
        kprintln!(
            "  MAC: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            a,
            b,
            c,
            d,
            e,
            f
        );
        kprintln!("  IPv4: {}", Ipv4Addr::from(net::GUEST_IP));
    }

    let (console_up, tx_bytes, tx_batches, rx_bytes) = console_dev::stats();
    kprintln!("virtio-console: {}", device_status(console_up));
    if console_up {
        kprintln!("  TX bytes: {}", tx_bytes);
        kprintln!("  TX batches: {}", tx_batches);
        kprintln!("  RX bytes: {}", rx_bytes);
    }
    print_balloon_stats();
}

fn execute(line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }

    let mut parts = trimmed.split_whitespace();
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next();
    let extra = parts.next();

    match cmd {
        "help" => {
            kprintln!("Available commands:");
            kprintln!("  help            Show this command list");
            kprintln!(
                "  info            Show kernel version, EL, CPU ID, MMU, VMA, and timer freq"
            );
            kprintln!("  cpuinfo         Show per-core timer and scheduler counters");
            kprintln!("  uptime          Show uptime in seconds");
            kprintln!("  mem             Show heap bounds and allocated/free bytes");
            kprintln!("  meminfo         Show 4 KiB physical frame and kernel heap stats");
            kprintln!("  ps              List active kernel threads");
            kprintln!("  blkinfo         Show virtio-blk device slot, MMIO base, and capacity");
            kprintln!("  balloon [status|inflate <pages>|deflate <pages>]  Manage reclaimed pages");
            kprintln!("  vmstat          Show paravirtualized device status and metrics");
            kprintln!("  netinfo         Show VirtIO-Net status, MAC, IPv4, and gateway");
            kprintln!("  ping [ip] [N]   Send N ICMP echo requests (1..=8, default 3)");
            kprintln!("  rand [N]        Print N random 64-bit words (1..=16, default 4)");
            kprintln!("  fsinfo          Show AegisFS sector and file counts");
            kprintln!("  ls [path]       List directory contents");
            kprintln!("  cat <file>      Show file contents");
            kprintln!("  touch <file>    Create an empty file if missing");
            kprintln!("  write <file> <text>  Create or replace a file");
            kprintln!("  append <file> <text> Add text to a file");
            kprintln!("  rm <file>       Remove a file");
            kprintln!("  mkdir <path>    Create a directory");
            kprintln!("  rmdir <path>    Remove an empty directory");
            kprintln!("  mv <old> <new>  Move or rename a file or directory");
            kprintln!("  exec <file> [&] Load and run an EL0 ELF64 binary (& for background)");
            kprintln!("  exec-stress [N] Run N concurrent EL0 hello.elf processes (1..=8)");
            kprintln!("  trace <on|off>  Toggle live timer and scheduler trace logging");
            kprintln!("  brk             Trigger a live BRK #0 synchronous trap");
            kprintln!("  clear           Clear the serial terminal");
            kprintln!("  reboot          Reboot via ARM PSCI SYSTEM_RESET");
            kprintln!("  halt            Power off via ARM PSCI SYSTEM_OFF");
        }
        "info" => {
            let mmu_status = if crate::mmu::is_enabled() {
                "enabled"
            } else {
                "disabled"
            };
            let kernel_vma = &raw const __kernel_virt_start as usize;
            kprintln!("Aegis v0.15.0 (aarch64-unknown-none)");
            kprintln!("  CurrentEL  : EL{}", read_current_el());
            kprintln!("  MIDR_EL1   : {:#010x}", read_midr_el1());
            kprintln!("  MMU        : {}", mmu_status);
            kprintln!(
                "  KernelVMA  : 0x{:04X}_{:04X}_{:04X}_{:04X} (TTBR1_EL1)",
                kernel_vma >> 48,
                (kernel_vma >> 32) & 0xffff,
                (kernel_vma >> 16) & 0xffff,
                kernel_vma & 0xffff
            );
            kprintln!("  CNTFRQ_EL0 : {} Hz", crate::timer::frequency_hz());
        }
        "cpuinfo" => {
            use crate::smp::{MAX_CPUS, cpu_local, online_cpus};

            kprintln!("online: {}/{}", online_cpus(), MAX_CPUS);
            kprintln!(
                "{:<3} {:<7} {:>12} {:>12} {:>12}",
                "CPU",
                "STATE",
                "TICKS",
                "IDLE",
                "CTX_SW"
            );
            for id in 0..MAX_CPUS {
                let cpu = cpu_local(id).unwrap();
                let state = if cpu.online.load(Ordering::Acquire) {
                    "ONLINE"
                } else {
                    "OFFLINE"
                };
                let idle = cpu.idle_ticks.load(Ordering::Relaxed);
                kprintln!(
                    "{:<3} {:<7} {:>12} {:>12} {:>12}",
                    id,
                    state,
                    cpu.ticks.load(Ordering::Relaxed),
                    idle,
                    cpu.ctx_switches.load(Ordering::Relaxed)
                );
            }
        }
        "uptime" => {
            let ms = crate::timer::uptime_ms();
            kprintln!("uptime: {}.{:02}s", ms / 1000, (ms % 1000) / 10);
        }
        "mem" => {
            let heap_start = &raw const __heap_start as usize;
            let heap_end = &raw const __heap_end as usize;
            let (allocated, free) = crate::allocator::stats();
            kprintln!(
                "heap: {:#x}..{:#x} ({} bytes)",
                heap_start,
                heap_end,
                heap_end - heap_start
            );
            kprintln!("  allocated : {} bytes", allocated);
            kprintln!("  free      : {} bytes", free);
        }
        "meminfo" => {
            let pmm = crate::pmm::stats();
            let free_kib = pmm.free_frames * (crate::platform::PAGE_SIZE / 1024);
            let free_mib = free_kib / 1024;
            let (allocated, free) = crate::allocator::stats();
            kprintln!("pmm:");
            kprintln!(
                "  managed   : {:#x}..{:#x}",
                pmm.managed_start,
                pmm.managed_end
            );
            kprintln!("  total     : {} frames", pmm.total_frames);
            kprintln!("  used      : {} frames", pmm.used_frames);
            kprintln!(
                "  free      : {} frames ({} KiB / {} MiB)",
                pmm.free_frames,
                free_kib,
                free_mib
            );
            kprintln!("heap:");
            kprintln!("  allocated : {} bytes", allocated);
            kprintln!("  free      : {} bytes", free);
        }
        "ps" => {
            kprintln!("{:<4} {:<9} {:<3} {}", "TID", "STATE", "CPU", "NAME");
            for info in crate::scheduler::snapshot().into_iter().flatten() {
                let cpu = info.cpu.map_or('-', |id| char::from(b'0' + id as u8));
                kprintln!("{:<4} {:<9} {:<3} {}", info.id, info.state, cpu, info.name);
            }
        }
        "blkinfo" => match crate::blk::info() {
            Some((slot, base, sectors)) => {
                kprintln!("virtio-blk:");
                kprintln!("  slot     : {}", slot);
                kprintln!("  mmio     : {:#010x}", base);
                kprintln!("  sectors  : {} (512 B each)", sectors);
                kprintln!("  capacity : {} KiB", sectors / 2);
            }
            None => {
                kprintln!("blkinfo: no virtio-blk device attached");
            }
        },
        "balloon" => match (arg, extra.map(str::parse::<usize>), parts.next()) {
            (None | Some("status"), None, None) => print_balloon_stats(),
            (Some(action @ ("inflate" | "deflate")), Some(Ok(pages)), None) => {
                let pages = pages.clamp(1, 256);
                let (operation, result) = if action == "inflate" {
                    ("inflated", balloon::inflate(pages))
                } else {
                    ("deflated", balloon::deflate(pages))
                };
                match result {
                    Ok(count) => {
                        kprintln!(
                            "{} {} pages ({} KiB)",
                            operation,
                            count,
                            count * KIB_PER_PAGE
                        );
                        print_balloon_stats();
                    }
                    Err(error) => kprintln!("{}", error),
                }
            }
            _ => kprintln!("usage: balloon [status|inflate <pages>|deflate <pages>]"),
        },
        "vmstat" => {
            if arg.is_none() {
                print_vmstat();
            } else {
                kprintln!("usage: vmstat");
            }
        }
        "netinfo" => {
            if arg.is_some() {
                kprintln!("usage: netinfo");
                return;
            }
            if !net_dev::is_available() {
                kprintln!("virtio-net: unavailable");
                return;
            }
            let [a, b, c, d, e, f] = net_dev::mac_addr();
            kprintln!("virtio-net: up");
            kprintln!(
                "  MAC     : {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                a,
                b,
                c,
                d,
                e,
                f
            );
            kprintln!(
                "  IPv4    : {}/{}",
                Ipv4Addr::from(net::GUEST_IP),
                u32::from_be_bytes(net::NETMASK).count_ones()
            );
            kprintln!("  gateway : {}", Ipv4Addr::from(net::GATEWAY_IP));
        }
        "ping" => {
            let dst = arg.map_or(Some(net::GATEWAY_IP), net::parse_ipv4);
            let count = extra.map_or(Some(3), |raw| raw.parse::<usize>().ok());
            let (Some(dst), Some(count), None) = (dst, count, parts.next()) else {
                kprintln!("usage: ping [ip] [count]");
                return;
            };
            if !net_dev::is_available() {
                kprintln!("ping: no virtio-net device attached");
                return;
            }
            let count = count.clamp(1, 8);
            let ip = Ipv4Addr::from(dst);
            let mut received = 0;
            for seq in 1..=count {
                match net::ping(dst, seq as u16, 1000) {
                    Ok(ms) => {
                        received += 1;
                        kprintln!("64 bytes from {}: icmp_seq={} time={} ms", ip, seq, ms);
                    }
                    Err(error) => kprintln!("ping: icmp_seq={} {}", seq, error),
                }
            }
            let loss = (count - received) * 100 / count;
            kprintln!(
                "{} packets transmitted, {} received, {}% packet loss",
                count,
                received,
                loss
            );
        }
        "rand" => {
            let count = match (arg, extra) {
                (None, None) => Some(4),
                (Some(raw), None) => raw.parse::<usize>().ok().map(|n| n.clamp(1, 16)),
                _ => None,
            };
            let Some(count) = count else {
                kprintln!("usage: rand [N]");
                return;
            };
            for _ in 0..count {
                match crate::rng::next_u64() {
                    Ok(value) => kprintln!("0x{:016x}", value),
                    Err(error) => {
                        kprintln!("rand: {}", error);
                        break;
                    }
                }
            }
        }
        "fsinfo" => {
            if arg.is_some() {
                kprintln!("usage: fsinfo");
                return;
            }
            let stats = fs::stats();
            if stats.total_sectors == 0 {
                kprintln!("fsinfo: AegisFS not mounted");
                return;
            }
            kprintln!(
                "AegisFS: {} sectors ({} used, {} free), {}/{} files",
                stats.total_sectors,
                stats.used_sectors,
                stats.free_sectors,
                stats.active_files,
                stats.max_files
            );
        }
        "ls" => {
            if extra.is_some() {
                kprintln!("usage: ls [path]");
                return;
            }
            if fs::stats().total_sectors == 0 {
                kprintln!("ls: AegisFS not mounted");
                return;
            }
            let mut path = [0; 48];
            let dir = match canonical_path(arg.unwrap_or("/"), &mut path) {
                Ok(dir) if fs::is_dir(dir) => dir,
                Ok(_) => {
                    kprintln!("ls: directory not found");
                    return;
                }
                Err(error) => {
                    kprintln!("ls: {}", error);
                    return;
                }
            };
            let mut name = [0; 48];
            for index in 0.. {
                let Some((len, size, is_dir)) = fs::entry_in_dir(dir, index, &mut name) else {
                    break;
                };
                let name = core::str::from_utf8(&name[..len]).unwrap();
                if is_dir {
                    kprintln!("<DIR>          {}", name);
                } else {
                    kprintln!("FILE {:>8} {}", size, name);
                }
            }
        }
        "touch" | "rm" | "mkdir" | "rmdir" => {
            let (Some(name), None) = (arg, extra) else {
                let operand = if matches!(cmd, "mkdir" | "rmdir") {
                    "path"
                } else {
                    "file"
                };
                kprintln!("usage: {} <{}>", cmd, operand);
                return;
            };
            let mut out = [0; 48];
            let result = canonical_path(name, &mut out).and_then(|path| match cmd {
                "touch" => fs::append_file(path, &[]),
                "rm" => fs::remove_file(path),
                "mkdir" => fs::mkdir(path),
                _ => fs::rmdir(path),
            });
            if let Err(error) = result {
                kprintln!("{}: {}", cmd, error);
            }
        }
        "mv" => {
            let (Some(old), Some(new), None) = (arg, extra, parts.next()) else {
                kprintln!("usage: mv <old> <new>");
                return;
            };
            let mut old_path = [0; 48];
            let mut new_path = [0; 48];
            let result = canonical_path(old, &mut old_path).and_then(|old| {
                canonical_path(new, &mut new_path).and_then(|new| fs::rename(old, new))
            });
            if let Err(error) = result {
                kprintln!("mv: {}", error);
            }
        }
        "write" | "append" => {
            let (Some(name), Some(_)) = (arg, extra) else {
                kprintln!("usage: {} <file> <text>", cmd);
                return;
            };
            let args = trimmed[cmd.len()..].trim_start();
            let text = args[name.len()..].trim_start().as_bytes();
            let mut path = [0; 48];
            let result = canonical_path(name, &mut path).and_then(|name| {
                if cmd == "write" {
                    fs::write_file(name, text)
                } else {
                    fs::append_file(name, text)
                }
            });
            if let Err(error) = result {
                kprintln!("{}: {}", cmd, error);
            }
        }
        "cat" => {
            let path = trimmed[cmd.len()..].trim();
            if path.is_empty() {
                kprintln!("usage: cat <file>");
                return;
            }
            match fs::read_file(path) {
                Ok(bytes) => {
                    for chunk in bytes.utf8_chunks() {
                        for ch in chunk.valid().chars() {
                            if !ch.is_control() || matches!(ch, '\n' | '\t') {
                                kprint!("{}", ch);
                            }
                        }
                        if !chunk.invalid().is_empty() {
                            kprint!("\u{FFFD}");
                        }
                    }
                    if !bytes.ends_with(b"\n") {
                        kprintln!();
                    }
                }
                Err(error) => kprintln!("cat: {}", error),
            }
        }
        "exec" => {
            let raw = trimmed[cmd.len()..].trim();
            let (path, background) = match raw.strip_suffix('&') {
                Some(prefix) => (prefix.trim(), true),
                None => (raw, false),
            };
            if path.is_empty() {
                kprintln!("usage: exec <file> [&]");
                return;
            }
            if background {
                match crate::user::spawn_elf(path) {
                    Ok(pid) => kprintln!("[exec] spawned pid={}", pid),
                    Err(error) => kprintln!("exec: {}", error),
                }
            } else {
                match crate::user::exec_elf(path) {
                    Ok(code) => kprintln!("[exec] exited with code {}", code),
                    Err(error) => kprintln!("exec: {}", error),
                }
            }
        }
        "exec-stress" => {
            if extra.is_some() {
                kprintln!("usage: exec-stress [N]");
                return;
            }
            let count = match arg {
                Some(raw) => match raw.parse::<usize>() {
                    Ok(n) => n.clamp(1, 8),
                    Err(_) => {
                        kprintln!("usage: exec-stress [N]");
                        return;
                    }
                },
                None => 4,
            };

            let mut pids = [0usize; 8];
            let mut spawned = 0usize;
            let mut err_count = 0usize;
            for _ in 0..count {
                match crate::user::spawn_elf("hello.elf") {
                    Ok(pid) => {
                        pids[spawned] = pid;
                        spawned += 1;
                    }
                    Err(error) => {
                        kprintln!("exec-stress: spawn failed: {}", error);
                        err_count += 1;
                    }
                }
            }

            let mut completed = 0usize;
            let mut ok_count = 0usize;
            for &pid in &pids[..spawned] {
                match crate::user::wait_pid(pid) {
                    Ok(0) => {
                        completed += 1;
                        ok_count += 1;
                    }
                    Ok(code) => {
                        completed += 1;
                        err_count += 1;
                        kprintln!("exec-stress: pid={} exited with code {}", pid, code);
                    }
                    Err(error) => {
                        err_count += 1;
                        kprintln!("exec-stress: wait pid={} failed: {}", pid, error);
                    }
                }
            }

            kprintln!(
                "[exec-stress] completed {}/{} processes (ok={}, err={})",
                completed,
                count,
                ok_count,
                err_count
            );
        }
        "trace" => match (arg, extra) {
            (Some("on"), None) => {
                crate::timer::set_trace(true);
                crate::scheduler::set_trace(true);
                kprintln!(
                    "trace: timer={} sched={}",
                    crate::timer::is_trace_enabled(),
                    crate::scheduler::is_trace_enabled()
                );
            }
            (Some("off"), None) => {
                crate::timer::set_trace(false);
                crate::scheduler::set_trace(false);
                kprintln!(
                    "trace: timer={} sched={}",
                    crate::timer::is_trace_enabled(),
                    crate::scheduler::is_trace_enabled()
                );
            }
            (None, None) => {
                kprintln!(
                    "trace: timer={} sched={}",
                    crate::timer::is_trace_enabled(),
                    crate::scheduler::is_trace_enabled()
                );
            }
            _ => kprintln!("usage: trace <on|off>"),
        },
        "brk" => {
            // SAFETY: The EL1 breakpoint handler advances `ELR_EL1` past `brk #0`.
            unsafe {
                core::arch::asm!("brk #0");
            }
        }
        "clear" => {
            kprint!("\x1b[2J\x1b[H");
        }
        "reboot" => {
            kprintln!("Rebooting via PSCI...");
            psci_call(PSCI_SYSTEM_RESET);
        }
        "halt" => {
            kprintln!("Halting via PSCI...");
            psci_call(PSCI_SYSTEM_OFF);
        }
        _ => {
            kprintln!("unknown command: '{}' (type 'help')", cmd);
        }
    }
}

pub extern "C" fn shell_main() -> ! {
    while crate::DEMO_WORKERS_DONE.load(core::sync::atomic::Ordering::Acquire) < 2 {
        crate::scheduler::sleep_ms(20);
    }

    let mut buf = [0u8; LINE_BUF_LEN];
    let mut len = 0usize;
    let mut last_cr = false;

    kprint!("aegis> ");

    loop {
        let Some(byte) = crate::uart::try_read_byte() else {
            crate::uart::wait_for_input();
            continue;
        };

        if byte == b'\n' && last_cr {
            last_cr = false;
            continue;
        }

        match byte {
            b'\r' | b'\n' => {
                last_cr = byte == b'\r';
                kprintln!();
                if let Ok(line) = core::str::from_utf8(&buf[..len]) {
                    execute(line);
                }
                len = 0;
                kprint!("aegis> ");
            }
            0x08 | 0x7F => {
                last_cr = false;
                if len > 0 {
                    len -= 1;
                    kprint!("\x08 \x08");
                }
            }
            0x20..=0x7E => {
                last_cr = false;
                if len < buf.len() {
                    buf[len] = byte;
                    len += 1;
                    crate::uart::write_byte(byte);
                }
            }
            _ => {
                last_cr = false;
            }
        }
    }
}
