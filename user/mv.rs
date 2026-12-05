#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::CStr;
use core::panic::PanicInfo;

const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_RENAME: u64 = 226;

fn sys_rename(old: &[u8], new: &[u8]) -> i64 {
    let result: i64;
    // SAFETY: Both path slices are readable for the duration of the syscall.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_RENAME,
            inlateout("x0") old.as_ptr() => result,
            in("x1") old.len(),
            in("x2") new.as_ptr(),
            in("x3") new.len(),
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
    if argc != 3 {
        stderr(b"usage: mv <old> <new>\n");
        sys_exit(1);
    }

    // SAFETY: The entry ABI supplies argc readable pointers to NUL-terminated strings.
    let (old, new) = unsafe {
        (
            CStr::from_ptr(argv.add(1).read().cast()).to_bytes(),
            CStr::from_ptr(argv.add(2).read().cast()).to_bytes(),
        )
    };
    if sys_rename(old, new) < 0 {
        stderr(b"mv: cannot rename ");
        stderr(old);
        stderr(b" to ");
        stderr(new);
        stderr(b"\n");
        sys_exit(1);
    }
    sys_exit(0);
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1)
}
