#![no_std]
#![no_main]

use core::arch::asm;
use core::fmt::{self, Write};
use core::panic::PanicInfo;

const SYS_READ: u64 = 63;
const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;

fn sys_read(buf: &mut [u8]) -> i64 {
    let result: i64;
    // SAFETY: fd 0 is passed in x0 and the slice is writable for the full requested length.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_READ,
            inlateout("x0") 0i64 => result,
            in("x1") buf.as_mut_ptr(),
            in("x2") buf.len(),
            options(nostack),
        );
    }
    result
}

fn sys_write(buf: &[u8]) -> i64 {
    let result: i64;
    // SAFETY: fd 1 is passed in x0 and the slice remains readable throughout the syscall.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_WRITE,
            inlateout("x0") 1i64 => result,
            in("x1") buf.as_ptr(),
            in("x2") buf.len(),
            options(nostack),
        );
    }
    result
}

fn sys_exit(status: i64) -> ! {
    // SAFETY: SYS_EXIT consumes the status in x0 and never returns.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_EXIT,
            in("x0") status,
            options(noreturn, nostack),
        );
    }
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

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let (mut lines, mut words, mut bytes) = (0u64, 0u64, 0u64);
    let mut in_word = false;
    let mut buf = [0; 256];
    loop {
        let count = sys_read(&mut buf);
        if count == 0 {
            break;
        }
        if count < 0 || count as usize > buf.len() {
            sys_exit(1);
        }
        bytes += count as u64;
        for &byte in &buf[..count as usize] {
            lines += u64::from(byte == b'\n');
            let word_byte = !matches!(byte, b' ' | b'\t' | b'\n' | b'\r');
            words += u64::from(word_byte && !in_word);
            in_word = word_byte;
        }
    }
    sys_exit(i64::from(writeln!(Stdout, "{lines} {words} {bytes}").is_err()));
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1);
}
