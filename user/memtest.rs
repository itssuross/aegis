#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::CStr;
use core::panic::PanicInfo;
use core::ptr::without_provenance_mut;

const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_SPAWN: u64 = 203;
const SYS_WAITPID: u64 = 204;
const SYS_MMAP: u64 = 212;
const SYS_MUNMAP: u64 = 213;
const SYS_MPROTECT: u64 = 220;
const PROT_NONE: u32 = 0;
const PROT_READ: u32 = 1;
const PROT_WRITE: u32 = 2;
const PROT_EXEC: u32 = 4;
const PAGE_SIZE: usize = 4096;
const MMAP_BASE: usize = 0x0100_0000;
const MMAP_LIMIT: usize = 0x1000_0000;

fn sys_mmap(hint: usize, len: usize, prot: u32) -> i64 {
    let result: i64;
    // SAFETY: SYS_MMAP takes a numeric address hint, length, and protection flags.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_MMAP,
            inlateout("x0") hint => result,
            in("x1") len,
            in("x2") u64::from(prot),
            options(nostack),
        );
    }
    result
}

fn sys_munmap(addr: usize, len: usize) -> i64 {
    let result: i64;
    // SAFETY: The caller retains no Rust references to pages released by SYS_MUNMAP.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_MUNMAP,
            inlateout("x0") addr => result,
            in("x1") len,
            options(nostack),
        );
    }
    result
}

fn sys_mprotect(addr: usize, len: usize, prot: u32) -> i64 {
    let result: i64;
    // SAFETY: SYS_MPROTECT takes numeric values, and no Rust references borrow the mapping.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_MPROTECT,
            inlateout("x0") addr => result,
            in("x1") len,
            in("x2") u64::from(prot),
            options(nostack),
        );
    }
    result
}

fn sys_spawn(path: &[u8], argv: &[[usize; 2]]) -> i64 {
    let result: i64;
    // SAFETY: The kernel validates the user buffers before reading the path and argument pairs.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_SPAWN,
            inlateout("x0") path.as_ptr() => result,
            in("x1") path.len(),
            in("x2") argv.as_ptr(),
            in("x3") argv.len(),
            options(nostack),
        );
    }
    result
}

fn sys_waitpid(pid: usize) -> i64 {
    let result: i64;
    // SAFETY: SYS_WAITPID takes a numeric PID and no user buffers.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_WAITPID,
            inlateout("x0") pid => result,
            options(nostack),
        );
    }
    result
}

fn sys_write(fd: usize, buf: &[u8]) -> i64 {
    let result: i64;
    // SAFETY: The slice remains readable throughout SYS_WRITE.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_WRITE,
            inlateout("x0") fd => result,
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

fn map(len: usize, prot: u32) -> Option<usize> {
    let addr = usize::try_from(sys_mmap(0, len, prot)).ok()?;
    (addr.is_multiple_of(PAGE_SIZE) && (MMAP_BASE..=MMAP_LIMIT - len).contains(&addr))
        .then_some(addr)
}

fn pattern(index: usize) -> u64 {
    0xA5A5_5A5A_A5A5_5A5A ^ (index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

fn fail() -> ! {
    let _ = sys_write(2, b"[memtest] fail\n");
    sys_exit(1);
}

fn test_mprotect() {
    let Some(page) = map(PAGE_SIZE, PROT_READ | PROT_WRITE) else {
        fail();
    };
    if sys_mprotect(page + 1, PAGE_SIZE, PROT_READ | PROT_EXEC) >= 0 {
        fail();
    }

    let word = without_provenance_mut::<u64>(page);
    // SAFETY: SYS_MMAP supplied a naturally aligned, writable page outside Rust allocations.
    unsafe { word.write_volatile(pattern(0)) };
    if sys_mprotect(page, PAGE_SIZE, PROT_READ) != 0 {
        fail();
    }
    // SAFETY: The aligned word remains readable and initialized after the permission change.
    if unsafe { word.read_volatile() } != pattern(0) {
        fail();
    }
    if sys_mprotect(page, PAGE_SIZE, PROT_READ | PROT_WRITE) != 0 {
        fail();
    }
    // SAFETY: SYS_MPROTECT restored write access to the aligned word.
    unsafe { word.write_volatile(pattern(1)) };
    // SAFETY: The aligned word remains mapped and initialized.
    if unsafe { word.read_volatile() } != pattern(1)
        || sys_munmap(page, PAGE_SIZE) != 0
        || sys_mprotect(page, PAGE_SIZE, PROT_NONE) >= 0
    {
        fail();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn _start(argc: usize, argv: *const *const u8) -> ! {
    const PATH: &[u8] = b"memtest.elf";
    const FAULT_ARG: &[u8] = b"--fault";

    if argc > 1 {
        // SAFETY: The kernel's entry ABI supplies argc readable pointers to NUL-terminated strings.
        let arg = unsafe { CStr::from_ptr((*argv.add(1)).cast()) };
        if arg.to_bytes() != FAULT_ARG {
            fail();
        }
        let Some(page) = map(PAGE_SIZE, PROT_READ) else {
            fail();
        };
        // SAFETY: The page is aligned and outside Rust allocations. The store must trap at EL0.
        unsafe { core::ptr::write_volatile(page as *mut u64, 0xDEAD_BEEF) };
        fail();
    }

    if sys_mmap(0, 0, PROT_READ) >= 0 || sys_mmap(0x123, PAGE_SIZE, PROT_READ) >= 0 {
        fail();
    }

    const LEN: usize = 3 * PAGE_SIZE;
    const WORDS: usize = LEN / size_of::<u64>();
    let Some(addr) = map(LEN, PROT_READ | PROT_WRITE) else {
        fail();
    };
    for index in 0..WORDS {
        let ptr = without_provenance_mut::<u64>(addr + index * size_of::<u64>());
        // SAFETY: SYS_MMAP supplied aligned, writable memory outside Rust allocations.
        unsafe { ptr.write_volatile(pattern(index)) };
    }
    for index in 0..WORDS {
        let ptr = without_provenance_mut::<u64>(addr + index * size_of::<u64>());
        // SAFETY: Each aligned word is still mapped and was initialized by the write loop.
        if unsafe { ptr.read_volatile() } != pattern(index) {
            fail();
        }
    }
    if sys_munmap(addr + PAGE_SIZE, PAGE_SIZE) != 0
        || sys_munmap(addr, PAGE_SIZE) != 0
        || sys_munmap(addr + 2 * PAGE_SIZE, PAGE_SIZE) != 0
    {
        fail();
    }
    if map(2 * PAGE_SIZE, PROT_READ | PROT_WRITE).is_none() {
        fail();
    }

    test_mprotect();
    let args = [PATH, FAULT_ARG].map(|arg| [arg.as_ptr() as usize, arg.len()]);
    let pid = sys_spawn(PATH, &args);
    if pid <= 0 || sys_waitpid(pid as usize) != -139 {
        fail();
    }

    let message = b"[memtest] ok\n";
    if sys_write(1, message) != message.len() as i64 {
        fail();
    }
    sys_exit(0);
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    fail()
}
