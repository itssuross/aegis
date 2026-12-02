#![no_std]
#![no_main]

use core::arch::asm;
use core::fmt::{self, Write};
use core::panic::PanicInfo;

const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_PROCINFO: u64 = 223;
const NAME_CAPACITY: usize = 44;
const PAGE_KIB: u64 = 4;

#[repr(C)]
struct ProcInfo {
    pid: u32,
    ppid: u32,
    state: u32,
    pages: u32,
    name_len: u32,
    name: [u8; NAME_CAPACITY],
}

const _: () = assert!(size_of::<ProcInfo>() == 64);

fn sys_procinfo(index: usize, info: &mut ProcInfo) -> i64 {
    let result: i64;
    // SAFETY: x1 points to a writable record with the kernel's ProcInfo layout.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_PROCINFO,
            inlateout("x0") index => result,
            in("x1") info as *mut ProcInfo,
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
            let written: i64;
            // SAFETY: fd 1 receives a readable slice for the duration of the syscall.
            unsafe {
                asm!(
                    "svc #0",
                    in("x8") SYS_WRITE,
                    inlateout("x0") 1usize => written,
                    in("x1") bytes.as_ptr(),
                    in("x2") bytes.len(),
                    options(nostack),
                );
            }
            if written <= 0 || written as usize > bytes.len() {
                return Err(fmt::Error);
            }
            bytes = &bytes[written as usize..];
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    if Stdout
        .write_str("PID  PPID  STATE    MEM      COMMAND\n")
        .is_err()
    {
        sys_exit(1);
    }
    let mut info = ProcInfo {
        pid: 0,
        ppid: 0,
        state: 0,
        pages: 0,
        name_len: 0,
        name: [0; NAME_CAPACITY],
    };
    for index in 0.. {
        match sys_procinfo(index, &mut info) {
            0 => sys_exit(0),
            1 => {}
            _ => sys_exit(1),
        }
        let state = match info.state {
            1 => "RUN",
            2 => "READY",
            3 => "BLOCK",
            _ => "?",
        };
        let len = (info.name_len as usize).min(info.name.len());
        let name = core::str::from_utf8(&info.name[..len]).unwrap_or("?");
        let mem = u64::from(info.pages) * PAGE_KIB;
        if writeln!(
            Stdout,
            "{:<3}  {:<4}  {state:<7}  {mem:>3} KiB  {name}",
            info.pid, info.ppid,
        )
        .is_err()
        {
            sys_exit(1);
        }
    }
    sys_exit(0);
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1)
}
