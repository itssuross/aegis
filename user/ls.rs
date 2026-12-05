#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::CStr;
use core::fmt::{self, Write};
use core::panic::PanicInfo;

const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_READDIR: u64 = 211;
const SYS_CHDIR: u64 = 227;
const SYS_GETCWD: u64 = 228;
const NAME_CAPACITY: usize = 48;
const ENOTDIR: i64 = -20;

fn sys_chdir(path: &[u8]) -> i64 {
    let result: i64;
    // SAFETY: The path slice is readable for the duration of the syscall.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_CHDIR,
            inlateout("x0") path.as_ptr() => result,
            in("x1") path.len(),
            options(nostack),
        );
    }
    result
}

fn sys_getcwd(path: &mut [u8]) -> i64 {
    let result: i64;
    // SAFETY: The path slice is writable for the duration of the syscall.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_GETCWD,
            inlateout("x0") path.as_mut_ptr() => result,
            in("x1") path.len(),
            options(nostack),
        );
    }
    result
}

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

struct Output(usize);

impl Write for Output {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut bytes = text.as_bytes();
        while !bytes.is_empty() {
            let written: i64;
            // SAFETY: The source slice is readable for the duration of the syscall.
            unsafe {
                asm!(
                    "svc #0",
                    in("x8") SYS_WRITE,
                    inlateout("x0") self.0 => written,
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

fn is_directory(name: &str, size: usize, cwd: &[u8]) -> Result<bool, i64> {
    if size != 0 {
        return Ok(false);
    }
    match sys_chdir(name.as_bytes()) {
        0 => match sys_chdir(cwd) {
            0 => Ok(true),
            errno => Err(errno),
        },
        ENOTDIR => Ok(false),
        errno => Err(errno),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn _start(argc: usize, argv: *const *const u8) -> ! {
    if argc > 1 {
        // SAFETY: The entry ABI supplies argc readable pointers to NUL-terminated strings.
        let path = unsafe { CStr::from_ptr(argv.add(1).read().cast()).to_bytes() };
        let result = sys_chdir(path);
        if result < 0 {
            let path = core::str::from_utf8(path).unwrap_or("<invalid path>");
            let _ = writeln!(Output(2), "ls: cannot open directory {path} ({result})");
            sys_exit(1);
        }
    }
    let mut cwd = [0; NAME_CAPACITY];
    let cwd_len = sys_getcwd(&mut cwd);
    if cwd_len <= 0 || cwd_len as usize > cwd.len() {
        let _ = writeln!(Output(2), "ls: cannot read working directory ({cwd_len})");
        sys_exit(1);
    }
    let cwd = &cwd[..cwd_len as usize];

    let mut index = 0;
    let mut name = [0; NAME_CAPACITY];
    loop {
        let mut size = 0;
        let len = sys_readdir(index, &mut name, &mut size);
        if len == 0 {
            sys_exit(0);
        }
        if len < 0 || len as usize > name.len() {
            let _ = writeln!(Output(2), "ls: cannot read directory entry ({len})");
            sys_exit(1);
        }
        let Ok(name) = core::str::from_utf8(&name[..len as usize]) else {
            sys_exit(1);
        };
        let written = match is_directory(name, size, cwd) {
            Ok(true) => writeln!(Output(1), "{name}/  <DIR>"),
            Ok(false) => writeln!(Output(1), "{name}  ({size} bytes)"),
            Err(errno) => {
                let _ = writeln!(
                    Output(2),
                    "ls: cannot check directory entry {name} ({errno})"
                );
                sys_exit(1);
            }
        };
        if written.is_err() {
            sys_exit(1);
        }
        index += 1;
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1)
}
