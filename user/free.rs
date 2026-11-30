#![no_std]
#![no_main]

use core::arch::asm;
use core::fmt::{self, Write};
use core::panic::PanicInfo;

const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_SYSINFO: u64 = 215;
const FRAME_KIB: u64 = 4;

#[repr(C)]
#[derive(Default)]
struct SysInfo {
    uptime_ms: u64,
    total_frames: u64,
    free_frames: u64,
    used_frames: u64,
    online_cpus: u64,
}

const _: () = assert!(size_of::<SysInfo>() == 40);

fn sys_sysinfo(info: &mut SysInfo) -> i64 {
    let result: i64;
    // SAFETY: x0 points to a writable SysInfo with the kernel's layout for the call.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_SYSINFO,
            inlateout("x0") info as *mut SysInfo => result,
            options(nostack),
        );
    }
    result
}

fn sys_write(buf: &[u8]) -> i64 {
    let result: i64;
    // SAFETY: fd 1 receives a slice that remains readable throughout the call.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_WRITE,
            inlateout("x0") 1usize => result,
            in("x1") buf.as_ptr(),
            in("x2") buf.len(),
            options(nostack),
        );
    }
    result
}

fn sys_exit(code: i64) -> ! {
    // SAFETY: SYS_EXIT takes a status in x0 and never returns.
    unsafe { asm!("svc #0", in("x8") SYS_EXIT, in("x0") code, options(noreturn, nostack)) }
}

struct Stdout;

impl Write for Stdout {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut bytes = text.as_bytes();
        while !bytes.is_empty() {
            let written = sys_write(bytes);
            if written <= 0 || written as usize > bytes.len() {
                return Err(fmt::Error);
            }
            bytes = &bytes[written as usize..];
        }
        Ok(())
    }
}

fn print_info(info: &SysInfo) -> fmt::Result {
    for (label, frames) in [
        ("total", info.total_frames),
        ("used", info.used_frames),
        ("free", info.free_frames),
    ] {
        writeln!(
            Stdout,
            "{label}: {frames} frames ({} KiB)",
            frames * FRAME_KIB
        )?;
    }
    writeln!(Stdout, "cpus: {} online", info.online_cpus)?;
    writeln!(Stdout, "uptime: {} ms", info.uptime_ms)
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let mut info = SysInfo::default();
    if sys_sysinfo(&mut info) != 0 || print_info(&info).is_err() {
        sys_exit(1);
    }
    sys_exit(0);
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1);
}
