#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::CStr;
use core::fmt::{self, Write};
use core::net::Ipv4Addr;
use core::panic::PanicInfo;

const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_PING: u64 = 217;

fn sys_write(fd: usize, bytes: &[u8]) -> i64 {
    let result: i64;
    // SAFETY: The slice remains readable for the duration of SYS_WRITE.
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

fn sys_ping(ip: u32, seq: u16) -> i64 {
    let result: i64;
    // SAFETY: SYS_PING takes scalar arguments in x0 through x2.
    unsafe {
        asm!(
            "svc #0",
            in("x8") SYS_PING,
            inlateout("x0") u64::from(ip) => result,
            in("x1") u64::from(seq),
            in("x2") 1000u64,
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
            let written = sys_write(self.0, bytes);
            if written <= 0 || written as usize > bytes.len() {
                return Err(fmt::Error);
            }
            bytes = &bytes[written as usize..];
        }
        Ok(())
    }
}

fn parse_ipv4(text: &str) -> Option<[u8; 4]> {
    let mut parts = text.split('.');
    let mut ip = [0; 4];
    for octet in &mut ip {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *octet = part.parse().ok()?;
    }
    parts.next().is_none().then_some(ip)
}

#[unsafe(no_mangle)]
pub extern "C" fn _start(argc: usize, argv: *const *const u8) -> ! {
    let arg = |index| {
        if index >= argc {
            return None;
        }
        // SAFETY: The entry ABI supplies argc readable pointers to NUL-terminated arguments.
        Some(unsafe { CStr::from_ptr(argv.add(index).read().cast()) }.to_str())
    };
    let Some(dst) = arg(1).map_or(Some([10, 0, 2, 2]), |raw| raw.ok().and_then(parse_ipv4)) else {
        let _ = Output(2).write_str("ping: invalid IPv4 address\n");
        sys_exit(1);
    };
    let Some(count) = arg(2).map_or(Some(3), |raw| raw.ok()?.parse::<usize>().ok()) else {
        let _ = Output(2).write_str("ping: invalid packet count\n");
        sys_exit(1);
    };

    let count = count.clamp(1, 8);
    let ip = Ipv4Addr::from(dst);
    let mut received = 0;
    for seq in 1..=count {
        let ms = sys_ping(u32::from_be_bytes(dst), seq as u16);
        if ms >= 0 {
            received += 1;
            let _ = writeln!(Output(1), "64 bytes from {ip}: icmp_seq={seq} time={ms} ms");
        }
    }
    let loss = (count - received) * 100 / count;
    let _ = writeln!(
        Output(1),
        "{count} packets transmitted, {received} received, {loss}% packet loss"
    );
    sys_exit(i64::from(received == 0));
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    sys_exit(1);
}
