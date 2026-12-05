#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::CStr;
use core::panic::PanicInfo;

const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_MKDIR: u64 = 224;

fn sys_mkdir(path: &[u8]) -> i64 {
    let result: i64;
    // SAFETY: The path bytes are readable for the duration of the syscall.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_MKDIR,
            inlateout("x0") path.as_ptr() => result,
            in("x1") path.len(),
            options(nostack),
        );
    }
    result
}

fn stderr(bytes: &[u8]) {
    // SAFETY: fd 2 receives a readable slice for the duration of the syscall.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_WRITE,
            inlateout("x0") 2usize => _,
            in("x1") bytes.as_ptr(),
            in("x2") bytes.len(),
            options(nostack),
        );
    }
}

fn sys_exit(code: i64) -> ! {
    // SAFETY: SYS_EXIT takes a status in x0 and never returns.
    unsafe { asm!("svc #0", in("x8") SYS_EXIT, in("x0") code, options(noreturn, nostack)) }
}

#[unsafe(no_mangle)]
pub extern "C" fn _start(argc: usize, argv: *const *const u8) -> ! {
    if argc < 2 {
        stderr(b"usage: mkdir <dir>...\n");
        sys_exit(1);
    }

    let mut failed = false;
    for index in 1..argc {
        // SAFETY: The entry ABI supplies argc readable pointers to NUL-terminated strings.
        let path = unsafe { CStr::from_ptr(argv.add(index).read().cast()).to_bytes() };
        if sys_mkdir(path) < 0 {
            stderr(b"mkdir: cannot create directory ");
            stderr(path);
            stderr(b"\n");
            failed = true;
        }
    }
    sys_exit(i64::from(failed));
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1)
}
