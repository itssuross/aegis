#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;

const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const MAX_ARG_BYTES: usize = 1024;

fn write_all(mut bytes: &[u8]) -> bool {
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
            return false;
        }
        bytes = &bytes[written as usize..];
    }
    true
}

fn sys_exit(code: i64) -> ! {
    // SAFETY: SYS_EXIT takes a status in x0 and never returns.
    unsafe { asm!("svc #0", in("x8") SYS_EXIT, in("x0") code, options(noreturn, nostack)) }
}

#[unsafe(no_mangle)]
pub extern "C" fn _start(argc: usize, argv: *const *const u8) -> ! {
    for index in 1..argc {
        // SAFETY: The Aegis entry ABI supplies argc readable pointers to NUL-terminated strings.
        let arg = unsafe { argv.add(index).read() };
        let mut len = 0;
        // SAFETY: The argument is readable through its terminator and the loop stops there.
        while len < MAX_ARG_BYTES && unsafe { arg.add(len).read() } != 0 {
            len += 1;
        }
        if len == MAX_ARG_BYTES {
            sys_exit(1);
        }
        // SAFETY: The scan established that all len bytes belong to this argument.
        let bytes = unsafe { core::slice::from_raw_parts(arg, len) };
        if (index > 1 && !write_all(b" ")) || !write_all(bytes) {
            sys_exit(1);
        }
    }
    sys_exit(i64::from(!write_all(b"\n")));
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1)
}
