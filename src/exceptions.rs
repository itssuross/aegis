use core::arch::{asm, naked_asm};

use crate::user::{E2BIG, MAX_ARG_PAYLOAD, MAX_ARGS};

const EC_SVC_AARCH64: u64 = 0x15;
const EC_BRK_AARCH64: u64 = 0x3C;

// AArch64 SVC puts the syscall number in x8 and returns the result in x0.
const SYS_CLOSE: u64 = 57;
const SYS_READ: u64 = 63;
const SYS_WRITE: u64 = 64;
const SYS_EXIT: u64 = 93;
const SYS_SCHED_YIELD: u64 = 124;
const SYS_SLEEP_MS: u64 = 200;
const SYS_OPEN: u64 = 201;
const SYS_PIPE: u64 = 202; // x0 points to two u32 descriptors.
const SYS_SPAWN: u64 = 203;
const SYS_WAITPID: u64 = 204;
const SYS_UPTIME_MS: u64 = 205;
const SYS_UNLINK: u64 = 206;
const SYS_FSINFO: u64 = 207; // x0 points to five u32 filesystem counters.
const SYS_DUP2: u64 = 208;
const SYS_GETRANDOM: u64 = 209;
const SYS_KILL: u64 = 210;
const SYS_READDIR: u64 = 211;
const SYS_MMAP: u64 = 212;
const SYS_MUNMAP: u64 = 213;
const SYS_GETPID: u64 = 214;
const SYS_SYSINFO: u64 = 215;
const SYS_NETINFO: u64 = 216;
const SYS_PING: u64 = 217;
const SYS_UDP_SENDTO: u64 = 218;
const SYS_UDP_RECVFROM: u64 = 219;

const EFAULT: i64 = -14;
const EINVAL: i64 = -22;
const ENAMETOOLONG: i64 = -36;
const ENOSYS: i64 = -38;

#[repr(C)]
#[allow(dead_code)]
pub struct TrapFrame {
    pub regs: [u64; 31],
    pub sp_el0: u64,
    pub elr_el1: u64,
    pub spsr_el1: u64,
}

#[repr(C)]
#[allow(dead_code)]
pub struct El0TrapFrame {
    pub regs: [u64; 31],
    pub elr_el1: u64,
    pub spsr_el1: u64,
    pub sp_el0: u64,
}

const _: () = assert!(core::mem::size_of::<El0TrapFrame>() == 272);
const _: () = assert!(core::mem::offset_of!(El0TrapFrame, elr_el1) == 248);
const _: () = assert!(core::mem::offset_of!(El0TrapFrame, spsr_el1) == 256);

unsafe extern "C" {
    static exception_vector_table: u8;
}

#[inline]
fn read_esr_el1() -> u64 {
    let esr: u64;
    // SAFETY: Reading `ESR_EL1` is valid at EL1 on AArch64 with no side effects.
    unsafe {
        asm!("mrs {}, esr_el1", out(reg) esr, options(nomem, nostack, preserves_flags));
    }
    esr
}

#[inline]
fn read_far_el1() -> u64 {
    let far: u64;
    // SAFETY: Reading `FAR_EL1` is valid at EL1 on AArch64 with no side effects.
    unsafe {
        asm!("mrs {}, far_el1", out(reg) far, options(nomem, nostack, preserves_flags));
    }
    far
}

fn user_ptr_readable(ptr: usize, len: usize) -> bool {
    user_ptr_accessible::<false>(ptr, len)
}

fn user_ptr_writable(ptr: usize, len: usize) -> bool {
    user_ptr_accessible::<true>(ptr, len)
}

fn user_ptr_accessible<const WRITE: bool>(ptr: usize, len: usize) -> bool {
    const USER_VA_LIMIT: usize = 0x0000_0080_0000_0000;
    let end = ptr.saturating_add(len);
    if ptr >= USER_VA_LIMIT || end >= USER_VA_LIMIT {
        return false;
    }
    if len == 0 {
        return true;
    }
    if ptr == 0 {
        return false;
    }

    let page_mask = !(crate::platform::PAGE_SIZE - 1);
    let mut va = ptr & page_mask;
    let last_page = (end - 1) & page_mask;

    let daif = crate::sync::irq_save_disable();
    let mut ok = true;
    loop {
        let par: u64;
        // SAFETY: AT queries EL0 stage-1 translation under the active `TTBR0_EL1`.
        // IRQs are masked so `PAR_EL1` is not clobbered before being read.
        unsafe {
            if WRITE {
                asm!(
                    "at s1e0w, {va}",
                    "isb",
                    "mrs {par}, par_el1",
                    va = in(reg) va,
                    par = out(reg) par,
                    options(nomem, nostack, preserves_flags),
                );
            } else {
                asm!(
                    "at s1e0r, {va}",
                    "isb",
                    "mrs {par}, par_el1",
                    va = in(reg) va,
                    par = out(reg) par,
                    options(nomem, nostack, preserves_flags),
                );
            }
        }
        if (par & 1) != 0 {
            ok = false;
            break;
        }
        if va == last_page {
            break;
        }
        va += crate::platform::PAGE_SIZE;
    }
    crate::sync::irq_restore(daif);
    ok
}

fn with_user_path(ptr: usize, len: usize, op: impl FnOnce(&str) -> i64) -> i64 {
    if len > crate::platform::PAGE_SIZE {
        return ENAMETOOLONG;
    }
    if !user_ptr_readable(ptr, len) {
        return EFAULT;
    }
    let bytes = if len == 0 {
        &[]
    } else {
        // SAFETY: The running process owns the validated readable mapping for the call.
        unsafe { core::slice::from_raw_parts(ptr as *const u8, len) }
    };
    match core::str::from_utf8(bytes) {
        Ok(path) => op(path),
        Err(_) => EINVAL,
    }
}

fn spawn_with_user_args(path: &str, argv: usize, argc: usize) -> i64 {
    if argv == 0 || argc == 0 {
        return crate::user::sys_spawn(path);
    }
    if argc > MAX_ARGS {
        return E2BIG;
    }
    let pair_size = size_of::<[usize; 2]>();
    if !user_ptr_readable(argv, argc * pair_size) {
        return EFAULT;
    }

    let mut args = [""; MAX_ARGS];
    let mut payload = (argc + 1) * size_of::<usize>();
    for (index, arg) in args[..argc].iter_mut().enumerate() {
        // SAFETY: The entire user array of (pointer, length) pairs is readable.
        let [ptr, len] =
            unsafe { ((argv + index * pair_size) as *const [usize; 2]).read_unaligned() };
        payload = payload.saturating_add(len).saturating_add(1);
        if payload > MAX_ARG_PAYLOAD {
            return E2BIG;
        }
        if !user_ptr_readable(ptr, len) {
            return EFAULT;
        }
        let bytes = if len == 0 {
            &[]
        } else {
            // SAFETY: The running process owns the validated readable pages for the call.
            unsafe { core::slice::from_raw_parts(ptr as *const u8, len) }
        };
        let Ok(value) = core::str::from_utf8(bytes) else {
            return EINVAL;
        };
        *arg = value;
    }
    crate::user::sys_spawn_with_args(path, &args[..argc])
}

fn readdir_to_user(index: usize, name_ptr: usize, name_cap: usize, size_ptr: usize) -> i64 {
    if !user_ptr_writable(name_ptr, name_cap) || !user_ptr_writable(size_ptr, size_of::<usize>()) {
        return EFAULT;
    }
    let mut name = [0; crate::fd::FILE_NAME_SIZE];
    let mut size = 0;
    let cap = name_cap.min(name.len());
    let len = crate::user::sys_readdir(index, &mut name[..cap], &mut size);
    if len > 0 {
        // SAFETY: The returned name fits in the validated destination, which cannot overlap
        // the kernel stack. The user size destination is writable for a full usize.
        unsafe {
            core::ptr::copy_nonoverlapping(name.as_ptr(), name_ptr as *mut u8, len as usize);
            (size_ptr as *mut usize).write_unaligned(size);
        }
    }
    len
}

fn udp_recvfrom_to_user(port: u16, buf_ptr: usize, cap: usize, meta_ptr: usize) -> i64 {
    if !user_ptr_writable(buf_ptr, cap)
        || (meta_ptr != 0 && !user_ptr_writable(meta_ptr, size_of::<[u32; 2]>()))
    {
        return EFAULT;
    }
    let dst = if cap == 0 {
        &mut []
    } else {
        // SAFETY: The calling process owns the validated writable payload buffer.
        unsafe { core::slice::from_raw_parts_mut(buf_ptr as *mut u8, cap) }
    };
    const NO_SOURCE_PORT: u32 = u32::MAX;
    let mut meta = [0, NO_SOURCE_PORT];
    let result = crate::user::sys_udp_recvfrom(port, dst, (meta_ptr != 0).then_some(&mut meta));
    if meta[1] != NO_SOURCE_PORT {
        // SAFETY: The metadata destination is validated and the payload borrow has ended.
        unsafe { (meta_ptr as *mut [u32; 2]).write_unaligned(meta) };
    }
    result
}

fn dispatch_syscall(frame: &El0TrapFrame) -> i64 {
    let x0 = frame.regs[0] as usize;
    let x1 = frame.regs[1] as usize;
    let x2 = frame.regs[2] as usize;
    let x3 = frame.regs[3] as usize;
    match frame.regs[8] {
        SYS_READ => {
            let len = x2.min(crate::platform::PAGE_SIZE);
            if !user_ptr_writable(x1, len) {
                return EFAULT;
            }
            let buf = if len == 0 {
                &mut []
            } else {
                // SAFETY: The validated writable pages are exclusively mapped by this process.
                // Scheduling restores its TTBR0 before this syscall resumes.
                unsafe { core::slice::from_raw_parts_mut(x1 as *mut u8, len) }
            };
            crate::user::sys_read(x0, buf)
        }
        SYS_WRITE => {
            if !user_ptr_readable(x1, x2) {
                return EFAULT;
            }
            let buf = if x2 == 0 {
                &[]
            } else {
                // SAFETY: The running process owns the validated readable mapping for the call.
                unsafe { core::slice::from_raw_parts(x1 as *const u8, x2) }
            };
            crate::user::sys_write(x0, buf)
        }
        SYS_OPEN => with_user_path(x0, x1, |path| crate::user::sys_open(path, x2 as u32)),
        SYS_UNLINK => with_user_path(x0, x1, crate::user::sys_unlink),
        SYS_FSINFO => {
            if !user_ptr_writable(x0, size_of::<[u32; 5]>()) {
                return EFAULT;
            }
            let stats = crate::fs::stats();
            let values = [
                stats.total_sectors as u32,
                stats.used_sectors as u32,
                stats.free_sectors as u32,
                stats.active_files as u32,
                stats.max_files as u32,
            ];
            // SAFETY: The full array fits in validated writable user pages.
            unsafe { (x0 as *mut [u32; 5]).write_unaligned(values) };
            0
        }
        SYS_CLOSE => crate::user::sys_close(x0),
        SYS_DUP2 => crate::user::sys_dup2(x0, x1),
        SYS_GETRANDOM => {
            let len = x1.min(256);
            if !user_ptr_writable(x0, len) {
                return EFAULT;
            }
            let buf = if len == 0 {
                &mut []
            } else {
                // SAFETY: The caller owns all validated writable pages for the call.
                unsafe { core::slice::from_raw_parts_mut(x0 as *mut u8, len) }
            };
            crate::user::sys_getrandom(buf)
        }
        SYS_PIPE => {
            if !user_ptr_writable(x0, size_of::<[u32; 2]>()) {
                return EFAULT;
            }
            match crate::user::sys_pipe() {
                Ok((read, write)) => {
                    // SAFETY: The full descriptor pair fits in validated writable user pages.
                    unsafe { (x0 as *mut [u32; 2]).write_unaligned([read as u32, write as u32]) };
                    0
                }
                Err(errno) => errno,
            }
        }
        SYS_SPAWN => with_user_path(x0, x1, |path| spawn_with_user_args(path, x2, x3)),
        SYS_WAITPID => crate::user::sys_waitpid(x0),
        SYS_KILL => crate::user::sys_kill(x0, x1),
        SYS_READDIR => readdir_to_user(x0, x1, x2, x3),
        SYS_MMAP => match u32::try_from(x2) {
            Ok(prot) => crate::user::sys_mmap(x0, x1, prot),
            Err(_) => EINVAL,
        },
        SYS_MUNMAP => crate::user::sys_munmap(x0, x1),
        SYS_GETPID => crate::user::sys_getpid(),
        SYS_SYSINFO => {
            if !user_ptr_writable(x0, size_of::<crate::user::SysInfo>()) {
                return EFAULT;
            }
            let mut info = crate::user::SysInfo::default();
            let result = crate::user::sys_sysinfo(&mut info);
            // SAFETY: The calling process owns the validated writable destination for the call.
            unsafe { (x0 as *mut crate::user::SysInfo).write_unaligned(info) };
            result
        }
        SYS_NETINFO => {
            if !user_ptr_writable(x0, size_of::<crate::user::NetInfo>()) {
                return EFAULT;
            }
            let mut info = crate::user::NetInfo::default();
            let result = crate::user::sys_netinfo(&mut info);
            // SAFETY: The full NetInfo fits in validated writable user pages.
            unsafe { (x0 as *mut crate::user::NetInfo).write_unaligned(info) };
            result
        }
        SYS_PING => crate::user::sys_ping(x0 as u32, x1 as u16, x2 as u64),
        SYS_UDP_SENDTO => {
            let len = (frame.regs[4] as usize).min(crate::net::MAX_UDP_PAYLOAD);
            if !user_ptr_readable(x3, len) {
                return EFAULT;
            }
            let payload = if len == 0 {
                &[]
            } else {
                // SAFETY: The process owns the readable mapping and resumes with its TTBR0.
                unsafe { core::slice::from_raw_parts(x3 as *const u8, len) }
            };
            crate::user::sys_udp_sendto(x0 as u32, x1 as u16, x2 as u16, payload)
        }
        SYS_UDP_RECVFROM => {
            udp_recvfrom_to_user(x0 as u16, x1, x2.min(crate::net::MAX_UDP_PAYLOAD), x3)
        }
        SYS_UPTIME_MS => crate::timer::uptime_ms() as i64,
        SYS_EXIT => crate::user::exit_to_el1(x0 as i32),
        SYS_SCHED_YIELD => {
            crate::scheduler::yield_now();
            0
        }
        SYS_SLEEP_MS => {
            crate::scheduler::sleep_ms(x0 as u64);
            0
        }
        _ => ENOSYS,
    }
}

pub fn init() {
    // SAFETY: `exception_vector_table` is a 2048-byte aligned EL1 vector table defined in `exceptions.S`.
    // Loading its address into `VBAR_EL1` followed by `isb` activates EL1 exception dispatch.
    unsafe {
        let table_addr = &raw const exception_vector_table as usize;
        asm!(
            "msr vbar_el1, {}",
            "isb",
            in(reg) table_addr,
            options(nomem, nostack, preserves_flags),
        );
    }
}

pub fn enable_irqs() {
    // SAFETY: Clearing DAIF.I unmasks IRQs at EL1 once the vector table and GICv2 are configured.
    unsafe {
        asm!(
            "msr daifclr, #2",
            "isb",
            options(nomem, nostack, preserves_flags),
        );
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn handle_sync_exception(frame: &mut TrapFrame) {
    let esr = read_esr_el1();
    let ec = (esr >> 26) & 0x3F;

    if ec == EC_BRK_AARCH64 {
        crate::kprintln!(
            "[exceptions] caught BRK trap at {:#x}, advancing ELR_EL1",
            frame.elr_el1
        );
        frame.elr_el1 += 4;
        return;
    }

    let far = read_far_el1();
    panic!(
        "synchronous EL1 exception: EC={:#x}, ESR_EL1={:#018x}, FAR_EL1={:#018x}, ELR_EL1={:#018x}",
        ec, esr, far, frame.elr_el1
    );
}

extern "C" fn dispatch_el0_sync(frame: &mut El0TrapFrame) {
    crate::user::terminate_if_signaled();
    let esr = read_esr_el1();
    let ec = (esr >> 26) & 0x3F;

    if ec == EC_SVC_AARCH64 {
        frame.regs[0] = dispatch_syscall(frame) as u64;
        crate::user::terminate_if_signaled();
        return;
    }

    let far = read_far_el1();
    crate::kprintln!(
        "[user] EL0 fault EC={:#x} ESR={:#x} ELR={:#x} FAR={:#x}",
        ec,
        esr,
        frame.elr_el1,
        far
    );
    crate::user::exit_to_el1(-1);
}

macro_rules! call_preserving_fp {
    ($dispatch:path) => {
        naked_asm!(
        "sub sp, sp, #544",
        "stp q0, q1, [sp, #0]",
        "stp q2, q3, [sp, #32]",
        "stp q4, q5, [sp, #64]",
        "stp q6, q7, [sp, #96]",
        "stp q8, q9, [sp, #128]",
        "stp q10, q11, [sp, #160]",
        "stp q12, q13, [sp, #192]",
        "stp q14, q15, [sp, #224]",
        "stp q16, q17, [sp, #256]",
        "stp q18, q19, [sp, #288]",
        "stp q20, q21, [sp, #320]",
        "stp q22, q23, [sp, #352]",
        "stp q24, q25, [sp, #384]",
        "stp q26, q27, [sp, #416]",
        "stp q28, q29, [sp, #448]",
        "stp q30, q31, [sp, #480]",
        "mrs x9, fpcr",
        "mrs x10, fpsr",
        "str x9, [sp, #512]",
        "str x10, [sp, #520]",
        "str x30, [sp, #528]",
        "bl {dispatch}",
        "ldr x30, [sp, #528]",
        "ldr x9, [sp, #512]",
        "ldr x10, [sp, #520]",
        "msr fpcr, x9",
        "msr fpsr, x10",
        "ldp q30, q31, [sp, #480]",
        "ldp q28, q29, [sp, #448]",
        "ldp q26, q27, [sp, #416]",
        "ldp q24, q25, [sp, #384]",
        "ldp q22, q23, [sp, #352]",
        "ldp q20, q21, [sp, #320]",
        "ldp q18, q19, [sp, #288]",
        "ldp q16, q17, [sp, #256]",
        "ldp q14, q15, [sp, #224]",
        "ldp q12, q13, [sp, #192]",
        "ldp q10, q11, [sp, #160]",
        "ldp q8, q9, [sp, #128]",
        "ldp q6, q7, [sp, #96]",
        "ldp q4, q5, [sp, #64]",
        "ldp q2, q3, [sp, #32]",
        "ldp q0, q1, [sp, #0]",
        "add sp, sp, #544",
        "ret",
            dispatch = sym $dispatch,
        );
    };
}

#[unsafe(export_name = "handle_el0_sync")]
#[unsafe(naked)]
pub extern "C" fn el0_sync_entry(_frame: &mut El0TrapFrame) {
    call_preserving_fp!(dispatch_el0_sync);
}

#[unsafe(export_name = "handle_irq_exception")]
#[unsafe(naked)]
pub extern "C" fn irq_entry(_frame: &mut TrapFrame) {
    call_preserving_fp!(handle_irq_exception);
}

extern "C" fn handle_irq_exception(_frame: &mut TrapFrame) {
    let spsr: u64;
    // SAFETY: IRQ entry saved SPSR_EL1 and no context switch has occurred in this handler.
    unsafe {
        asm!("mrs {}, spsr_el1", out(reg) spsr, options(nomem, nostack, preserves_flags));
    }
    let iar = crate::gic::acknowledge();
    let irq_id = iar & 0x3FF;

    match irq_id {
        crate::gic::TIMER_IRQ_ID => crate::timer::handle_irq(iar),
        crate::gic::UART0_IRQ_ID => {
            crate::uart::handle_irq();
            crate::gic::end_of_interrupt(iar);
        }
        0..=1019 => crate::gic::end_of_interrupt(iar),
        _ => {}
    }
    if (spsr & 0x1F) == 0 {
        crate::user::terminate_if_signaled();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn handle_unhandled_exception(frame: &mut TrapFrame, vector: u64) {
    let esr = read_esr_el1();
    let far = read_far_el1();
    panic!(
        "unhandled exception vector {}: ESR_EL1={:#018x}, FAR_EL1={:#018x}, ELR_EL1={:#018x}, SPSR_EL1={:#018x}",
        vector, esr, far, frame.elr_el1, frame.spsr_el1
    );
}
