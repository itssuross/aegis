#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;

const SYS_CLOSE: u64 = 57;
const SYS_READ: u64 = 63;
const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_OPEN: u64 = 201;
const O_RDONLY: usize = 0;
const MAX_ARG_BYTES: usize = 1024;

// SAFETY: The arguments and buffer permissions must match the selected syscall.
unsafe fn syscall(number: u64, arg0: usize, arg1: usize, arg2: usize) -> i64 {
    let result: i64;
    // SAFETY: The Aegis syscall ABI preserves the input registers other than x0.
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

fn sys_exit(code: i64) -> ! {
    // SAFETY: SYS_EXIT takes a status in x0 and never returns.
    unsafe { asm!("svc #0", in("x8") SYS_EXIT, in("x0") code, options(noreturn, nostack)) }
}

fn write_all(fd: usize, mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        // SAFETY: The slice remains readable for the duration of SYS_WRITE.
        let count = unsafe { syscall(SYS_WRITE, fd, bytes.as_ptr() as usize, bytes.len()) };
        if count <= 0 || count as usize > bytes.len() {
            return false;
        }
        bytes = &bytes[count as usize..];
    }
    true
}

fn stream(fd: usize) -> bool {
    let mut buf = [0; 256];
    loop {
        // SAFETY: SYS_READ receives a writable buffer of the supplied length.
        let count = unsafe { syscall(SYS_READ, fd, buf.as_mut_ptr() as usize, buf.len()) };
        if count == 0 {
            return true;
        }
        if count < 0 || count as usize > buf.len() {
            write_all(2, b"cat: read failed\n");
            return false;
        }
        if !write_all(1, &buf[..count as usize]) {
            write_all(2, b"cat: write failed\n");
            return false;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn _start(argc: usize, argv: *const *const u8) -> ! {
    if argc <= 1 {
        sys_exit(i64::from(!stream(0)));
    }
    for index in 1..argc {
        // SAFETY: The Aegis entry ABI supplies argc readable pointers to NUL-terminated strings.
        let arg = unsafe { argv.add(index).read() };
        let mut len = 0;
        // SAFETY: The argument is readable through its terminator and the loop stops there.
        while len < MAX_ARG_BYTES && unsafe { arg.add(len).read() } != 0 {
            len += 1;
        }
        if len == MAX_ARG_BYTES {
            write_all(2, b"cat: filename too long\n");
            sys_exit(1);
        }
        // SAFETY: The scan established that all len bytes belong to this filename.
        let path = unsafe { core::slice::from_raw_parts(arg, len) };
        // SAFETY: The path is readable for the duration of SYS_OPEN.
        let fd = unsafe { syscall(SYS_OPEN, path.as_ptr() as usize, path.len(), O_RDONLY) };
        if fd < 0 {
            write_all(2, b"cat: cannot open ");
            write_all(2, path);
            write_all(2, b"\n");
            sys_exit(1);
        }
        let copied = stream(fd as usize);
        // SAFETY: SYS_CLOSE takes the open descriptor in x0.
        let closed = unsafe { syscall(SYS_CLOSE, fd as usize, 0, 0) };
        if closed < 0 {
            write_all(2, b"cat: close failed\n");
        }
        if !copied || closed < 0 {
            sys_exit(1);
        }
    }
    sys_exit(0);
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1)
}
