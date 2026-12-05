#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::CStr;
use core::fmt::{self, Write};
use core::panic::PanicInfo;

const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_VMSTAT: u64 = 229;
const SYS_BALLOON: u64 = 230;

#[repr(C)]
#[derive(Default)]
struct VmStat {
    blk_available: u8,
    rng_available: u8,
    net_available: u8,
    console_available: u8,
    balloon_available: u8,
    _pad: [u8; 3],
    console_tx_bytes: u64,
    console_tx_batches: u64,
    console_rx_bytes: u64,
    balloon_inflated_pages: u64,
    balloon_target_pages: u32,
    _pad2: u32,
}

const _: () = assert!(size_of::<VmStat>() == 48);
const _: () = assert!(core::mem::offset_of!(VmStat, console_tx_bytes) == 8);
const _: () = assert!(core::mem::offset_of!(VmStat, balloon_target_pages) == 40);

// SAFETY: The selected syscall's pointer arguments must be valid for its access.
unsafe fn syscall(number: u64, arg0: usize, arg1: usize, arg2: usize) -> i64 {
    let result: i64;
    // SAFETY: SVC arguments follow the kernel ABI, which preserves registers other than x0.
    unsafe {
        asm!(
            "svc #0",
            in("x8") number,
            inlateout("x0") arg0 => result,
            in("x1") arg1,
            in("x2") arg2,
            options(nostack),
        );
    }
    result
}

fn sys_vmstat(stats: &mut VmStat) -> i64 {
    // SAFETY: stats is a writable record with the kernel's layout.
    unsafe { syscall(SYS_VMSTAT, stats as *mut VmStat as usize, 0, 0) }
}

fn sys_balloon(op: usize, pages: usize) -> i64 {
    // SAFETY: SYS_BALLOON takes only scalar arguments.
    unsafe { syscall(SYS_BALLOON, op, pages, 0) }
}

fn sys_exit(code: i32) -> ! {
    // SAFETY: SYS_EXIT takes a status in x0 and never returns.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_EXIT,
            in("x0") code as u64,
            options(noreturn, nostack),
        );
    }
}

struct Stdout;

impl Write for Stdout {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut bytes = text.as_bytes();
        while !bytes.is_empty() {
            // SAFETY: The slice stays readable throughout the call.
            let written = unsafe { syscall(SYS_WRITE, 1, bytes.as_ptr() as usize, bytes.len()) };
            if written <= 0 || written as usize > bytes.len() {
                return Err(fmt::Error);
            }
            bytes = &bytes[written as usize..];
        }
        Ok(())
    }
}

fn status(available: u8) -> &'static str {
    if available != 0 {
        "active"
    } else {
        "unavailable"
    }
}

fn print_stats(stats: &VmStat) -> fmt::Result {
    for (name, available) in [
        ("virtio-blk", stats.blk_available),
        ("virtio-rng", stats.rng_available),
        ("virtio-net", stats.net_available),
    ] {
        writeln!(Stdout, "{name}: {}", status(available))?;
    }
    writeln!(
        Stdout,
        "virtio-console: {}",
        status(stats.console_available)
    )?;
    writeln!(Stdout, "  TX bytes: {}", stats.console_tx_bytes)?;
    writeln!(Stdout, "  TX batches: {}", stats.console_tx_batches)?;
    writeln!(Stdout, "  RX bytes: {}", stats.console_rx_bytes)?;
    writeln!(
        Stdout,
        "virtio-balloon: {}",
        status(stats.balloon_available)
    )?;
    writeln!(Stdout, "  inflated: {} pages", stats.balloon_inflated_pages)?;
    writeln!(Stdout, "  target: {} pages", stats.balloon_target_pages)
}

fn balloon_test() -> bool {
    if sys_balloon(0, 0) != 0 {
        return false;
    }
    let inflated = sys_balloon(1, 4);
    if inflated <= 0 {
        return false;
    }
    let count = sys_balloon(0, 0);
    let deflated = sys_balloon(2, inflated as usize);
    let remaining = sys_balloon(0, 0);
    (inflated, count, deflated, remaining) == (4, 4, 4, 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn _start(argc: usize, argv: *const *const u8) -> ! {
    let mut stats = VmStat::default();
    if sys_vmstat(&mut stats) != 0 || print_stats(&stats).is_err() {
        sys_exit(1);
    }

    // SAFETY: If argc exceeds one, argv[1] is a NUL-terminated argument on the initial stack.
    let test_requested = argc > 1
        && unsafe { CStr::from_ptr(argv.add(1).read().cast()).to_bytes() == b"--balloon-test" };
    if test_requested {
        if !balloon_test() {
            let _ = writeln!(Stdout, "[vmstat] balloon test failed");
            sys_exit(1);
        }
        if writeln!(Stdout, "[vmstat] balloon-ok").is_err() {
            sys_exit(1);
        }
    }
    sys_exit(0);
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1);
}
