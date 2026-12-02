#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::CStr;
use core::panic::PanicInfo;

const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_NANOSLEEP: u64 = 221;
const SYS_CLOCK_GETTIME: u64 = 222;
const MILLIS_PER_SEC: u64 = 1_000;
const NANOS_PER_MILLI: u64 = 1_000_000;

#[repr(C)]
#[derive(Default)]
struct TimeSpec {
    tv_sec: u64,
    tv_nsec: u64,
}

const _: () = assert!(size_of::<TimeSpec>() == 16);

fn sys_nanosleep(req: &TimeSpec) -> i64 {
    let result: i64;
    // SAFETY: x0 points to a readable TimeSpec for the duration of the syscall.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_NANOSLEEP,
            inlateout("x0") req as *const TimeSpec => result,
            options(nostack),
        );
    }
    result
}

fn sys_clock_gettime(time: &mut TimeSpec) {
    // SAFETY: x0 points to a writable TimeSpec for the duration of the syscall.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_CLOCK_GETTIME,
            inlateout("x0") time as *mut TimeSpec => _,
            options(nostack),
        );
    }
}

fn sys_write(fd: usize, bytes: &[u8]) -> i64 {
    let result: i64;
    // SAFETY: The slice is readable throughout the syscall.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_WRITE,
            inlateout("x0") fd => result,
            in("x1") bytes.as_ptr(),
            in("x2") bytes.len(),
            options(nostack),
        );
    }
    result
}

fn sys_exit(code: i64) -> ! {
    // SAFETY: SYS_EXIT takes a status in x0 and never returns.
    unsafe { asm!("svc #0", in("x8") SYS_EXIT, in("x0") code, options(noreturn, nostack)) }
}

fn parse_duration(arg: &str) -> Option<TimeSpec> {
    let (digits, seconds) = if let Some(digits) = arg.strip_suffix("ms") {
        (digits, false)
    } else if let Some(digits) = arg.strip_suffix('s') {
        (digits, true)
    } else {
        (arg, false)
    };
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value = digits.parse::<u64>().ok()?;
    if value == 0 {
        return None;
    }

    Some(if seconds {
        TimeSpec {
            tv_sec: value,
            tv_nsec: 0,
        }
    } else {
        TimeSpec {
            tv_sec: value / MILLIS_PER_SEC,
            tv_nsec: value % MILLIS_PER_SEC * NANOS_PER_MILLI,
        }
    })
}

fn usage() -> ! {
    let mut bytes = b"usage: sleep.elf <duration>[ms|s]\n".as_slice();
    while !bytes.is_empty() {
        let written = sys_write(2, bytes);
        if written <= 0 || written as usize > bytes.len() {
            break;
        }
        bytes = &bytes[written as usize..];
    }
    sys_exit(1);
}

#[unsafe(no_mangle)]
pub extern "C" fn _start(argc: usize, argv: *const *const u8) -> ! {
    if argc != 2 {
        usage();
    }
    // SAFETY: The entry ABI provides argc readable pointers to NUL-terminated strings.
    let arg = unsafe { CStr::from_ptr(argv.add(1).read().cast()) };
    let Some(req) = arg.to_str().ok().and_then(parse_duration) else {
        usage();
    };
    let mut before = TimeSpec::default();
    let mut after = TimeSpec::default();
    sys_clock_gettime(&mut before);
    let result = sys_nanosleep(&req);
    sys_clock_gettime(&mut after);
    sys_exit(i64::from(result != 0));
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1);
}
