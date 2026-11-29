#![no_std]
#![no_main]

use core::arch::asm;
use core::fmt::{self, Write};
use core::panic::PanicInfo;

const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_READDIR: u64 = 211;
const NAME_CAPACITY: usize = 48;

fn sys_readdir(index: usize, name: &mut [u8], size: &mut usize) -> i64 {
    let result: i64;
    // SAFETY: The name slice and size word are writable for the duration of the syscall.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_READDIR,
            inlateout("x0") index => result,
            in("x1") name.as_mut_ptr(),
            in("x2") name.len(),
            in("x3") size as *mut usize,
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
                    inlateout("x0") 1i64 => written,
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
    let mut index = 0;
    let mut name = [0; NAME_CAPACITY];
    loop {
        let mut size = 0;
        let len = sys_readdir(index, &mut name, &mut size);
        if len == 0 {
            sys_exit(0);
        }
        if len < 0 || len as usize > name.len() {
            sys_exit(1);
        }
        let Ok(name) = core::str::from_utf8(&name[..len as usize]) else {
            sys_exit(1);
        };
        if writeln!(Stdout, "{name}  ({size} bytes)").is_err() {
            sys_exit(1);
        }
        index += 1;
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1)
}
