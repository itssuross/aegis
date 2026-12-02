use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const TICK_HZ: u64 = 100;

static TICKS: AtomicU64 = AtomicU64::new(0);
static START_COUNTER: AtomicU64 = AtomicU64::new(u64::MAX);
static TRACE_ENABLED: AtomicBool = AtomicBool::new(false);

#[inline]
fn read_cntpct() -> u64 {
    let count: u64;
    // SAFETY: Reading `CNTPCT_EL0` is valid at EL1.
    unsafe {
        asm!("isb", "mrs {}, cntpct_el0", out(reg) count, options(nomem, nostack, preserves_flags));
    }
    count
}

#[inline]
fn read_cntfrq() -> u64 {
    let freq: u64;
    // SAFETY: Reading `CNTFRQ_EL0` is valid at EL1 on AArch64 with no side effects.
    unsafe {
        asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nomem, nostack, preserves_flags));
    }
    freq
}

#[inline]
fn write_cntp_tval(ticks: u64) {
    // SAFETY: Writing `CNTP_TVAL_EL0` programs the EL1 physical timer countdown value.
    unsafe {
        asm!(
            "msr cntp_tval_el0, {}",
            "isb",
            in(reg) ticks,
            options(nomem, nostack, preserves_flags),
        );
    }
}

#[inline]
fn write_cntp_ctl(val: u64) {
    // SAFETY: Writing `CNTP_CTL_EL0` configures the EL1 physical timer enable and mask bits.
    unsafe {
        asm!(
            "msr cntp_ctl_el0, {}",
            "isb",
            in(reg) val,
            options(nomem, nostack, preserves_flags),
        );
    }
}

pub fn init() {
    init_cpu();
}

pub fn init_cpu() {
    let _ = START_COUNTER.compare_exchange(
        u64::MAX,
        read_cntpct(),
        Ordering::Relaxed,
        Ordering::Relaxed,
    );
    reload();
    write_cntp_ctl(1); // ENABLE=1, IMASK=0
}

fn reload() {
    write_cntp_tval(read_cntfrq() / TICK_HZ);
}

pub fn set_trace(enabled: bool) {
    TRACE_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn is_trace_enabled() -> bool {
    TRACE_ENABLED.load(Ordering::Relaxed)
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

pub fn uptime_ms() -> u64 {
    (ticks() * 1000) / TICK_HZ
}

#[allow(dead_code, reason = "used by monotonic deadlines and SYS_CLOCK_GETTIME")]
pub fn uptime_ns() -> u64 {
    let start = START_COUNTER.load(Ordering::Relaxed);
    let elapsed = read_cntpct().saturating_sub(start);
    let nanos = u128::from(elapsed) * 1_000_000_000 / u128::from(read_cntfrq());
    nanos.min(u128::from(u64::MAX)) as u64
}

pub fn frequency_hz() -> u64 {
    read_cntfrq()
}

pub fn handle_irq(iar: u32) {
    reload();
    crate::smp::current_cpu()
        .ticks
        .fetch_add(1, Ordering::Relaxed);

    if crate::scheduler::is_current_idle() {
        crate::smp::record_idle_tick();
    }
    if crate::smp::cpu_id() == 0 {
        let tick = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
        if TRACE_ENABLED.load(Ordering::Relaxed) {
            crate::kprintln!("[timer] tick #{}", tick);
        }
    }
    crate::gic::end_of_interrupt(iar);
    crate::scheduler::on_timer_tick();
}
