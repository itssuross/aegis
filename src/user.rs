use alloc::boxed::Box;
use alloc::vec::Vec;
use core::arch::asm;
use core::sync::atomic::{AtomicU16, AtomicUsize, Ordering};

use crate::fd::{
    EBADF, FILE_NAME_SIZE, FdKind, FdTable, O_APPEND, O_CREAT, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY,
};
use crate::mmu::{PROT_EXEC, PROT_READ, PROT_WRITE, PageFlags, PageTable};
use crate::pipe::{self, PipeHandle};
use crate::platform::{PAGE_SIZE, phys_to_virt};
use crate::scheduler::{ThreadState, WaitQueue};
use crate::sync::IrqSpinLock;

const ELF_HDR_SIZE: usize = 64;
const ELF_PHDR_SIZE: usize = 56;
const ELF_MAGIC: [u8; 4] = *b"\x7FELF";
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ET_EXEC: u16 = 2;
const EM_AARCH64: u16 = 0xB7;
const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

const USER_VA_BASE: usize = 0x0040_0000;
const USER_STACK_GUARD: usize = 0x007F_E000; // 4 KiB unmapped guard page
const USER_STACK_BASE: usize = 0x007F_F000;
const USER_STACK_TOP: usize = 0x0080_0000;
const USER_MMAP_BASE: usize = 0x0100_0000;
const USER_MMAP_LIMIT: usize = 0x1000_0000;
const MAX_MMAP_PAGES_PER_PROC: usize = 64;
const MAX_PROCS: usize = 16;
const PROC_NAME_SIZE: usize = 44;
const EXIT_HISTORY_LEN: usize = 32;
const NANOS_PER_SEC: u64 = 1_000_000_000;
const MAX_SLEEP_NS: u64 = 60 * NANOS_PER_SEC;
pub(crate) const MAX_ARGS: usize = 16;
pub(crate) const MAX_ARG_PAYLOAD: usize = 1024;
const SIGINT: usize = 2;
const SIGKILL: usize = 9;
const SIGSEGV: usize = 11;
const ROOT_CWD: [u8; 48] = {
    let mut cwd = [0; 48];
    cwd[0] = b'/';
    cwd
};

const ENOENT: i64 = -2;
const ESRCH: i64 = -3;
const EINTR: i64 = -4;
const EIO: i64 = -5;
pub(crate) const E2BIG: i64 = -7;
const ENOEXEC: i64 = -8;
const ECHILD: i64 = -10;
const EAGAIN: i64 = -11;
const ENOMEM: i64 = -12;
const EEXIST: i64 = -17;
const ENODEV: i64 = -19;
const ENOTDIR: i64 = -20;
const EISDIR: i64 = -21;
const EINVAL: i64 = -22;
const ENFILE: i64 = -23;
const EMFILE: i64 = -24;
const ENOSPC: i64 = -28;
const ERANGE: i64 = -34;
const ENAMETOOLONG: i64 = -36;
const ENOTEMPTY: i64 = -39;
const ETIMEDOUT: i64 = -110;

const _: () = assert!(USER_STACK_GUARD + PAGE_SIZE == USER_STACK_BASE);
const _: () = assert!(USER_STACK_BASE + PAGE_SIZE == USER_STACK_TOP);
const _: () = assert!((USER_MMAP_LIMIT - 1) / PAGE_SIZE <= u16::MAX as usize);

static NEXT_ASID: AtomicU16 = AtomicU16::new(1);
static NEXT_PID: AtomicUsize = AtomicUsize::new(1);
static FOREGROUND_PID: AtomicUsize = AtomicUsize::new(0);
static REAPER_STARTED: IrqSpinLock<bool> = IrqSpinLock::new(false);
static PROC_WAITQ: WaitQueue = WaitQueue::new();

type EntropySource = fn(&mut [u8]) -> Result<(), &'static str>;
static ENTROPY_SOURCE: IrqSpinLock<Option<EntropySource>> = IrqSpinLock::new(None);

unsafe extern "C" {
    fn enter_el0(entry: usize, user_sp: usize, argc: usize, argv: usize) -> !;
}

#[derive(Clone, Copy, Default)]
struct MmapPage {
    number: u16,
    prot: u32,
}

struct UserAddressSpace {
    asid: u16,
    pt: Option<PageTable>,
    frames: Vec<usize>,
    mmap_pages: Box<[MmapPage; MAX_MMAP_PAGES_PER_PROC]>,
    mmap_page_count: usize,
}

impl UserAddressSpace {
    fn ttbr0(&self) -> u64 {
        let root = self.pt.as_ref().expect("page table missing").root_phys() as u64;
        ((self.asid as u64) << 48) | root
    }

    fn mmap_range(&self, hint: usize, count: usize) -> Option<(usize, usize)> {
        let pages = &self.mmap_pages[..self.mmap_page_count];
        if hint != 0 && hint + count <= USER_MMAP_LIMIT / PAGE_SIZE {
            let index = pages.partition_point(|page| usize::from(page.number) < hint);
            if pages
                .get(index)
                .is_none_or(|page| usize::from(page.number) >= hint + count)
            {
                return Some((hint, index));
            }
        }

        let mut start = USER_MMAP_BASE / PAGE_SIZE;
        for (index, page) in pages.iter().enumerate() {
            let number = usize::from(page.number);
            if start + count <= number {
                return Some((start, index));
            }
            start = number + 1;
        }
        (start + count <= USER_MMAP_LIMIT / PAGE_SIZE).then_some((start, pages.len()))
    }

    fn mmap(&mut self, hint: usize, count: usize, prot: u32) -> i64 {
        if count > MAX_MMAP_PAGES_PER_PROC - self.mmap_page_count {
            return ENOMEM;
        }
        let Some((start, index)) = self.mmap_range(hint, count) else {
            return ENOMEM;
        };
        let pt = self.pt.as_mut().expect("page table missing");
        let end = start + count;
        for page in start..end {
            if map_mmap_page(pt, page, prot).is_err() {
                for mapped in start..page {
                    free_mmap_page(pt, self.asid, mapped);
                }
                return ENOMEM;
            }
        }

        self.mmap_pages
            .copy_within(index..self.mmap_page_count, index + count);
        for (slot, page) in self.mmap_pages[index..index + count]
            .iter_mut()
            .zip(start..end)
        {
            *slot = MmapPage {
                number: page as u16,
                prot,
            };
        }
        self.mmap_page_count += count;
        crate::mmu::flush_asid(self.asid);
        if prot & PROT_EXEC != 0 {
            sync_user_code();
        }
        (start * PAGE_SIZE) as i64
    }

    fn mapped_range(&self, start: usize, count: usize) -> Option<core::ops::Range<usize>> {
        let pages = &self.mmap_pages[..self.mmap_page_count];
        let index = pages
            .binary_search_by_key(&(start as u16), |page| page.number)
            .ok()?;
        let end = index + count;
        (usize::from(pages.get(end - 1)?.number) == start + count - 1).then_some(index..end)
    }

    fn mprotect(&mut self, start: usize, count: usize, prot: u32) -> i64 {
        let Some(range) = self.mapped_range(start, count) else {
            return EINVAL;
        };
        let pt = self.pt.as_mut().expect("page table missing");
        for page in start..start + count {
            let Some((phys, _)) = pt.translate(page * PAGE_SIZE) else {
                return EINVAL;
            };
            if prot & PROT_EXEC != 0 {
                clean_user_code(phys);
            }
        }
        for page in &mut self.mmap_pages[range] {
            if page.prot != prot {
                pt.protect_4k_asid(usize::from(page.number) * PAGE_SIZE, prot, self.asid)
                    .expect("validated mmap page missing");
                page.prot = prot;
            }
        }
        if prot & PROT_EXEC != 0 {
            sync_user_code();
        }
        0
    }

    fn munmap(&mut self, start: usize, count: usize) -> i64 {
        let Some(range) = self.mapped_range(start, count) else {
            return EINVAL;
        };

        let pt = self.pt.as_mut().expect("page table missing");
        for page in start..start + count {
            free_mmap_page(pt, self.asid, page);
        }
        self.mmap_pages
            .copy_within(range.end..self.mmap_page_count, range.start);
        self.mmap_page_count -= count;
        0
    }
}

fn map_mmap_page(pt: &mut PageTable, page: usize, prot: u32) -> Result<(), &'static str> {
    let phys = crate::pmm::alloc_frame().ok_or("user: out of physical memory")?;
    if let Err(err) = pt.map_user_4k(page * PAGE_SIZE, phys, prot) {
        crate::pmm::free_frame(phys);
        return Err(err);
    }
    if prot & PROT_EXEC != 0 {
        clean_user_code(phys);
    }
    Ok(())
}

fn free_mmap_page(pt: &mut PageTable, asid: u16, page: usize) {
    let phys = pt
        .unmap_4k_asid(page * PAGE_SIZE, asid)
        .expect("tracked mmap page missing");
    crate::pmm::free_frame(phys);
}

impl Drop for UserAddressSpace {
    fn drop(&mut self) {
        if let Some(pt) = &mut self.pt {
            for page in &self.mmap_pages[..self.mmap_page_count] {
                free_mmap_page(pt, self.asid, usize::from(page.number));
            }
        }
        if self.asid != 0 {
            crate::mmu::flush_asid(self.asid);
        }
        drop(self.pt.take());
        for phys in self.frames.drain(..) {
            crate::pmm::free_frame(phys);
        }
    }
}

struct Process {
    pid: usize,
    parent_pid: Option<usize>,
    cwd: [u8; 48],
    cwd_len: usize,
    executable_name: [u8; PROC_NAME_SIZE],
    tid: Option<usize>,
    asid: u16,
    entry: usize,
    stack: InitialStack,
    foreground_root: Option<usize>,
    interactive_shell: bool,
    addr_space: Option<UserAddressSpace>,
    fds: Option<Box<FdTable>>,
    pending_signal: Option<usize>,
    exit_code: Option<i64>,
    completed: bool,
    reaping: bool,
}

#[derive(Clone, Copy)]
struct InitialStack {
    sp: usize,
    argc: usize,
    argv: usize,
}

#[derive(Clone, Copy)]
enum Launch {
    Background,
    Foreground,
    InteractiveShell,
}

#[derive(Clone, Copy)]
struct ExitRecord {
    pid: usize,
    parent_pid: Option<usize>,
    code: i64,
}

struct ProcessTable {
    procs: [Option<Process>; MAX_PROCS],
    exits: [Option<ExitRecord>; EXIT_HISTORY_LEN],
    exit_cursor: usize,
}

impl ProcessTable {
    const fn new() -> Self {
        Self {
            procs: [const { None }; MAX_PROCS],
            exits: [None; EXIT_HISTORY_LEN],
            exit_cursor: 0,
        }
    }

    fn by_tid(&mut self, tid: usize) -> Option<&mut Process> {
        self.procs
            .iter_mut()
            .flatten()
            .find(|proc| !proc.completed && proc.tid == Some(tid))
    }

    fn active(&self, pid: usize) -> Option<&Process> {
        self.procs
            .iter()
            .flatten()
            .find(|proc| proc.pid == pid && !proc.completed)
    }

    fn foreground_root(&self) -> Option<usize> {
        self.active(FOREGROUND_PID.load(Ordering::Relaxed))?
            .foreground_root
    }

    fn set_foreground_leaf(&self, root: usize) {
        let mut leaf = self.active(root);
        while let Some(parent) = leaf {
            let child = self
                .procs
                .iter()
                .flatten()
                .filter(|proc| proc.parent_pid == Some(parent.pid) && !proc.completed)
                .max_by_key(|proc| proc.pid);
            if child.is_none() {
                break;
            }
            leaf = child;
        }
        FOREGROUND_PID.store(leaf.map_or(0, |proc| proc.pid), Ordering::Relaxed);
    }

    fn record_exit(&mut self, exit: ExitRecord) {
        self.exits[self.exit_cursor] = Some(exit);
        self.exit_cursor = (self.exit_cursor + 1) % EXIT_HISTORY_LEN;
    }

    fn take_exit(&mut self, pid: usize) -> Option<i64> {
        for slot in &mut self.exits {
            if slot.is_some_and(|exit| exit.pid == pid) {
                return slot.take().map(|exit| exit.code);
            }
        }
        None
    }

    fn has_exit(&self, pid: usize) -> bool {
        self.exits.iter().flatten().any(|exit| exit.pid == pid)
    }

    fn has_child(&self, parent_pid: usize, pid: usize) -> bool {
        self.procs
            .iter()
            .flatten()
            .any(|proc| proc.pid == pid && proc.parent_pid == Some(parent_pid))
            || self
                .exits
                .iter()
                .flatten()
                .any(|exit| exit.pid == pid && exit.parent_pid == Some(parent_pid))
    }
}

static PROCESSES: IrqSpinLock<ProcessTable> = IrqSpinLock::new(ProcessTable::new());

pub enum ElfBytes<'a> {
    Borrowed(&'a [u8]),
    Owned(Vec<u8>),
}

impl ElfBytes<'_> {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Borrowed(slice) => slice,
            Self::Owned(vec) => vec.as_slice(),
        }
    }
}

pub trait ElfSource<'a> {
    fn filename(&self) -> Option<&'a str> {
        None
    }

    fn into_elf_bytes(self) -> Result<ElfBytes<'a>, &'static str>;
}

impl<'a> ElfSource<'a> for &'a str {
    fn filename(&self) -> Option<&'a str> {
        Some(self)
    }

    fn into_elf_bytes(self) -> Result<ElfBytes<'a>, &'static str> {
        crate::fs::read_file(self).map(ElfBytes::Owned)
    }
}

impl<'a> ElfSource<'a> for &'a [u8] {
    fn into_elf_bytes(self) -> Result<ElfBytes<'a>, &'static str> {
        Ok(ElfBytes::Borrowed(self))
    }
}

impl<'a> ElfSource<'a> for &'a Vec<u8> {
    fn into_elf_bytes(self) -> Result<ElfBytes<'a>, &'static str> {
        Ok(ElfBytes::Borrowed(self.as_slice()))
    }
}

#[inline]
fn read_u16(buf: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
}

#[inline]
fn read_u32(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

#[inline]
fn read_u64(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
        buf[offset + 4],
        buf[offset + 5],
        buf[offset + 6],
        buf[offset + 7],
    ])
}

fn alloc_asid(procs: &[Option<Process>; MAX_PROCS]) -> u16 {
    loop {
        let asid = loop {
            let cur = NEXT_ASID.load(Ordering::Relaxed);
            let next = if cur == u16::MAX { 1 } else { cur + 1 };
            if NEXT_ASID
                .compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                break cur;
            }
        };
        if !procs.iter().flatten().any(|proc| proc.asid == asid) {
            return asid;
        }
    }
}

extern "C" fn el0_task_entry(proc_idx: usize) -> ! {
    let tid = crate::scheduler::current_tid();
    let (entry, stack) = {
        let mut table = PROCESSES.lock();
        let proc = table.procs[proc_idx]
            .as_mut()
            .expect("el0_task_entry: missing process control block");
        proc.tid = Some(tid);
        let startup = (proc.entry, proc.stack);
        let pid = proc.pid;
        if proc.foreground_root == Some(pid) {
            table.set_foreground_leaf(pid);
        }
        startup
    };
    terminate_if_signaled();
    // SAFETY: The scheduler installed the process's TTBR0 with an executable entry
    // and a writable stack page containing the serialized argument vector.
    unsafe { enter_el0(entry, stack.sp, stack.argc, stack.argv) }
}

extern "C" fn el0_reaper(_arg: usize) -> ! {
    loop {
        PROC_WAITQ.wait_until(|| {
            let table = PROCESSES.lock();
            table
                .procs
                .iter()
                .flatten()
                .any(|proc| proc.completed && !proc.reaping)
        });

        loop {
            let candidate = {
                let mut table = PROCESSES.lock();
                let mut picked = None;
                for (idx, slot) in table.procs.iter_mut().enumerate() {
                    if let Some(proc) = slot.as_mut()
                        && proc.completed
                        && !proc.reaping
                    {
                        proc.reaping = true;
                        picked = Some((
                            idx,
                            proc.tid,
                            ExitRecord {
                                pid: proc.pid,
                                parent_pid: proc.parent_pid,
                                code: proc.exit_code.unwrap_or(-1),
                            },
                        ));
                        break;
                    }
                }
                picked
            };

            let Some((proc_idx, tid, exit)) = candidate else {
                break;
            };

            if let Some(tid) = tid {
                crate::scheduler::join(tid);
            }

            let reaped = {
                let mut table = PROCESSES.lock();
                let taken = if table.procs[proc_idx]
                    .as_ref()
                    .is_some_and(|proc| proc.pid == exit.pid)
                {
                    table.procs[proc_idx].take()
                } else {
                    None
                };
                table.record_exit(exit);
                taken
            };
            drop(reaped);
            PROC_WAITQ.wake_all();
        }
    }
}

fn ensure_reaper_started() -> Result<(), &'static str> {
    let mut started = REAPER_STARTED.lock();
    if !*started {
        crate::scheduler::spawn_with_ttbr0("reaper", el0_reaper, 0, crate::mmu::kernel_ttbr0())
            .ok_or("user: scheduler task slots exhausted")?;
        *started = true;
    }
    Ok(())
}

fn pending_signal() -> Option<usize> {
    let tid = crate::scheduler::current_tid();
    PROCESSES.lock().by_tid(tid)?.pending_signal
}

pub fn terminate_if_signaled() {
    if pending_signal().is_some() {
        exit_to_el1(0);
    }
}

fn kill_pid(pid: Option<usize>, sig: usize) -> bool {
    let (target, tid) = {
        let mut table = PROCESSES.lock();
        let target = pid.unwrap_or_else(|| FOREGROUND_PID.load(Ordering::Relaxed));
        let Some(proc) = table
            .procs
            .iter_mut()
            .flatten()
            .find(|proc| proc.pid == target && !proc.completed)
        else {
            return false;
        };
        if pid.is_none() && proc.interactive_shell {
            return false;
        }
        if proc.pending_signal != Some(SIGKILL) {
            proc.pending_signal = Some(sig);
        }
        (target, proc.tid)
    };
    if let Some(tid) = tid {
        crate::scheduler::interrupt(tid, || {
            PROCESSES
                .lock()
                .by_tid(tid)
                .is_some_and(|proc| proc.pid == target && proc.pending_signal.is_some())
        });
    }
    true
}

pub fn sys_kill(pid: usize, sig: usize) -> i64 {
    if !matches!(sig, SIGINT | SIGKILL) {
        return EINVAL;
    }
    if kill_pid(Some(pid), sig) { 0 } else { ESRCH }
}

pub fn sigint_foreground() -> bool {
    kill_pid(None, SIGINT)
}

pub fn exit_to_el1(code: i32) -> ! {
    exit_process(code, None)
}

#[allow(dead_code, reason = "EL0 abort handler before exception wiring")]
pub fn handle_user_fault(ec: u64, _esr: u64, far: u64) -> ! {
    let tid = crate::scheduler::current_tid();
    let pid = PROCESSES
        .lock()
        .by_tid(tid)
        .expect("missing faulting process")
        .pid;
    crate::kprintln!(
        "[user] fault pid={} ec={:#x} far={:#x} (SIGSEGV)",
        pid,
        ec,
        far
    );
    exit_process(0, Some(SIGSEGV))
}

fn exit_process(code: i32, signal: Option<usize>) -> ! {
    let tid = crate::scheduler::current_tid();
    // SAFETY: Clearing `SP_EL0` at EL1 before exiting the EL0 thread has no memory side effects.
    unsafe {
        asm!("msr sp_el0, xzr", options(nomem, nostack, preserves_flags));
    }
    crate::scheduler::set_current_ttbr0(crate::mmu::kernel_ttbr0());

    let fds = PROCESSES
        .lock()
        .by_tid(tid)
        .and_then(|proc| proc.fds.take());
    if let Some(mut fds) = fds {
        fds.close_all();
    }

    let addr_space = {
        let mut table = PROCESSES.lock();
        let foreground_root = table.foreground_root();
        let addr_space = table.by_tid(tid).and_then(|proc| {
            proc.exit_code = Some(
                signal
                    .or(proc.pending_signal)
                    .map_or(i64::from(code), |sig| -128 - sig as i64),
            );
            proc.completed = true;
            proc.addr_space.take()
        });
        if let Some(root) = foreground_root {
            table.set_foreground_leaf(root);
        }
        addr_space
    };
    drop(addr_space);
    PROC_WAITQ.wake_all();

    crate::scheduler::exit_current();
}

fn load_elf_image(image: &[u8]) -> Result<(UserAddressSpace, usize, usize), &'static str> {
    if image.len() < ELF_HDR_SIZE {
        return Err("elf: image shorter than 64-byte header");
    }
    if image[0..4] != ELF_MAGIC {
        return Err("elf: invalid ELF magic");
    }
    if image[4] != ELFCLASS64 {
        return Err("elf: expected 64-bit ELF");
    }
    if image[5] != ELFDATA2LSB {
        return Err("elf: expected little-endian ELF");
    }
    if read_u16(image, 16) != ET_EXEC {
        return Err("elf: expected ET_EXEC image");
    }
    if read_u16(image, 18) != EM_AARCH64 {
        return Err("elf: expected AArch64 machine");
    }

    let entry = read_u64(image, 24) as usize;
    if !(USER_VA_BASE..USER_STACK_GUARD).contains(&entry) {
        return Err("elf: entry point outside user memory");
    }

    let phoff = read_u64(image, 32) as usize;
    let phentsize = usize::from(read_u16(image, 54));
    let phnum = usize::from(read_u16(image, 56));
    if phnum == 0 {
        return Err("elf: no program headers");
    }
    if phentsize < ELF_PHDR_SIZE {
        return Err("elf: invalid program header entry size");
    }

    let ph_table_end = phnum
        .checked_mul(phentsize)
        .and_then(|size| phoff.checked_add(size))
        .ok_or("elf: program header table overflow")?;
    if ph_table_end > image.len() {
        return Err("elf: program header table out of bounds");
    }

    let mut load_segments = 0usize;
    let mut entry_executable = false;
    for index in 0..phnum {
        let ph = &image[phoff + index * phentsize..][..ELF_PHDR_SIZE];
        if read_u32(ph, 0) != PT_LOAD {
            continue;
        }
        let p_flags = read_u32(ph, 4);
        let p_offset = read_u64(ph, 8) as usize;
        let p_vaddr = read_u64(ph, 16) as usize;
        let p_filesz = read_u64(ph, 32) as usize;
        let p_memsz = read_u64(ph, 40) as usize;

        if (p_flags & PF_W) != 0 && (p_flags & PF_X) != 0 {
            return Err("elf: segment violates W^X");
        }
        if p_filesz > p_memsz {
            return Err("elf: segment filesz exceeds memsz");
        }
        let file_end = p_offset
            .checked_add(p_filesz)
            .ok_or("elf: segment file offset overflow")?;
        if file_end > image.len() {
            return Err("elf: segment exceeds image bounds");
        }
        let seg_end = p_vaddr
            .checked_add(p_memsz)
            .ok_or("elf: segment address overflow")?;
        if p_vaddr < USER_VA_BASE
            || seg_end > USER_STACK_GUARD
            || (p_memsz == 0 && p_vaddr >= USER_STACK_GUARD)
        {
            return Err("elf: segment outside user memory");
        }
        if (p_flags & PF_X) != 0 && (p_vaddr..seg_end).contains(&entry) {
            entry_executable = true;
        }
        load_segments += 1;
    }
    if load_segments == 0 {
        return Err("elf: no PT_LOAD segments");
    }
    if !entry_executable {
        return Err("elf: entry point not in executable segment");
    }

    let pt = PageTable::new().ok_or("elf: out of physical memory")?;
    let mut addr_space = UserAddressSpace {
        asid: 0,
        pt: Some(pt),
        frames: Vec::new(),
        mmap_pages: Box::new([MmapPage::default(); MAX_MMAP_PAGES_PER_PROC]),
        mmap_page_count: 0,
    };

    let page_mask = !(PAGE_SIZE - 1);
    let mut mapped_pages: Vec<(usize, usize, u32)> = Vec::new();
    for index in 0..phnum {
        let ph = &image[phoff + index * phentsize..][..ELF_PHDR_SIZE];
        if read_u32(ph, 0) != PT_LOAD {
            continue;
        }
        let p_flags = read_u32(ph, 4);
        let p_offset = read_u64(ph, 8) as usize;
        let p_vaddr = read_u64(ph, 16) as usize;
        let p_filesz = read_u64(ph, 32) as usize;
        let p_memsz = read_u64(ph, 40) as usize;
        if p_memsz == 0 {
            continue;
        }

        let first_page = p_vaddr & page_mask;
        let last_page = (p_vaddr + p_memsz - 1) & page_mask;
        let file_end = p_vaddr + p_filesz;

        let mut va_page = first_page;
        loop {
            let phys = if let Some(entry) = mapped_pages.iter_mut().find(|p| p.0 == va_page) {
                let combined = entry.2 | p_flags;
                if (combined & PF_W) != 0 && (combined & PF_X) != 0 {
                    return Err("elf: overlapping W+X segments on same page");
                }
                entry.2 = combined;
                entry.1
            } else {
                let phys = crate::pmm::alloc_frame().ok_or("elf: out of physical memory")?;
                addr_space.frames.push(phys);
                mapped_pages.push((va_page, phys, p_flags));
                phys
            };

            let copy_lo = va_page.max(p_vaddr);
            let copy_hi = (va_page + PAGE_SIZE).min(file_end);
            if copy_lo < copy_hi {
                let dst_off = copy_lo - va_page;
                let src_off = p_offset + (copy_lo - p_vaddr);
                let copy_len = copy_hi - copy_lo;
                // SAFETY: `src_off..src_off + copy_len` was bounds-checked against `image`, and
                // the destination lies within the direct map of our exclusively owned 4 KiB frame.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        image.as_ptr().add(src_off),
                        (phys_to_virt(phys) + dst_off) as *mut u8,
                        copy_len,
                    );
                }
            }

            if va_page == last_page {
                break;
            }
            va_page += PAGE_SIZE;
        }
    }

    let pt = addr_space.pt.as_mut().expect("page table missing");
    for &(va_page, phys, p_flags) in &mapped_pages {
        let flags = if (p_flags & PF_X) != 0 {
            PageFlags::UserRx
        } else if (p_flags & PF_W) != 0 {
            PageFlags::UserRw
        } else {
            PageFlags::UserRo
        };
        if flags == PageFlags::UserRx {
            clean_user_code(phys);
        }
        pt.map_4k(va_page, phys, flags)?;
    }

    let stack_phys = crate::pmm::alloc_frame().ok_or("elf: out of physical memory")?;
    addr_space.frames.push(stack_phys);
    addr_space.pt.as_mut().expect("page table missing").map_4k(
        USER_STACK_BASE,
        stack_phys,
        PageFlags::UserRw,
    )?;

    sync_user_code();
    Ok((addr_space, entry, stack_phys))
}

fn clean_user_code(phys: usize) {
    let page_virt = phys_to_virt(phys);
    for line in (page_virt..page_virt + PAGE_SIZE).step_by(64) {
        // SAFETY: `line` is a 64-byte aligned address in the direct map of an owned frame.
        unsafe {
            asm!("dc cvau, {}", in(reg) line, options(nostack, preserves_flags));
        }
    }
}

fn sync_user_code() {
    // SAFETY: Ensures PTE and code writes are visible and invalidates stale I-cache lines across SMP cores.
    unsafe {
        asm!(
            "dsb ish",
            "ic ialluis",
            "dsb ish",
            "isb",
            options(nostack, preserves_flags),
        );
    }
}

fn validate_args(args: &[&str]) -> Result<(), &'static str> {
    if args.len() > MAX_ARGS {
        return Err("user: arguments too large");
    }
    let mut payload = (args.len() + 1) * size_of::<usize>();
    for arg in args {
        payload = payload.saturating_add(arg.len()).saturating_add(1);
        if payload > MAX_ARG_PAYLOAD {
            return Err("user: arguments too large");
        }
        if arg.as_bytes().contains(&0) {
            return Err("user: argument contains NUL");
        }
    }
    Ok(())
}

fn write_initial_stack(stack_phys: usize, args: &[&str]) -> InitialStack {
    // SAFETY: The caller owns this mapped stack frame and has not published its page table.
    let stack = unsafe { &mut *(phys_to_virt(stack_phys) as *mut [u8; PAGE_SIZE]) };
    let mut offset = USER_STACK_TOP - USER_STACK_BASE;
    let mut pointers = [0usize; MAX_ARGS + 1];
    for (arg, pointer) in args.iter().zip(&mut pointers).rev() {
        offset -= arg.len() + 1;
        stack[offset..offset + arg.len()].copy_from_slice(arg.as_bytes());
        stack[offset + arg.len()] = 0;
        *pointer = USER_STACK_BASE + offset;
    }
    let argv = (offset & !7) - (args.len() + 1) * size_of::<usize>();
    for (slot, pointer) in stack[argv..]
        .chunks_exact_mut(size_of::<usize>())
        .zip(&pointers[..=args.len()])
    {
        slot.copy_from_slice(&pointer.to_le_bytes());
    }
    InitialStack {
        sp: USER_STACK_BASE + (argv & !15),
        argc: args.len(),
        argv: USER_STACK_BASE + argv,
    }
}

fn spawn_process(
    image: &[u8],
    filename: Option<&str>,
    parent_pid: Option<usize>,
    args: &[&str],
    launch: Launch,
) -> Result<usize, &'static str> {
    let (mut addr_space, entry, stack_phys) = load_elf_image(image)?;
    let stack = write_initial_stack(stack_phys, args);
    let mut executable_name = [0; PROC_NAME_SIZE];
    if let Some(filename) = filename {
        let name = filename.strip_prefix("./").unwrap_or(filename).as_bytes();
        let len = name.len().min(executable_name.len() - 1);
        executable_name[..len].copy_from_slice(&name[..len]);
    }

    let (proc_idx, pid, ttbr0) = {
        let mut table = PROCESSES.lock();
        let Some(slot_idx) = table.procs.iter().position(Option::is_none) else {
            drop(table);
            drop(addr_space);
            return Err("user: process table full");
        };
        let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed);
        let (fds, foreground_root, cwd, cwd_len) = if let Some(parent_pid) = parent_pid {
            let parent = table
                .active(parent_pid)
                .ok_or("user: parent descriptor table unavailable")?;
            let fds = parent
                .fds
                .as_ref()
                .ok_or("user: parent descriptor table unavailable")?;
            (
                Box::new(fds.clone_table()),
                parent.foreground_root,
                parent.cwd,
                parent.cwd_len,
            )
        } else {
            (
                Box::new(FdTable::new_stdio()),
                (!matches!(launch, Launch::Background)).then_some(pid),
                ROOT_CWD,
                1,
            )
        };
        let asid = alloc_asid(&table.procs);
        addr_space.asid = asid;
        let ttbr0 = addr_space.ttbr0();
        table.procs[slot_idx] = Some(Process {
            pid,
            parent_pid,
            cwd,
            cwd_len,
            executable_name,
            tid: None,
            asid,
            entry,
            stack,
            foreground_root,
            interactive_shell: matches!(launch, Launch::InteractiveShell),
            addr_space: Some(addr_space),
            fds: Some(fds),
            pending_signal: None,
            exit_code: None,
            completed: false,
            reaping: false,
        });
        if let Some(root) = foreground_root
            && table.foreground_root() == Some(root)
        {
            table.set_foreground_leaf(root);
        }
        (slot_idx, pid, ttbr0)
    };

    let Some(tid) = crate::scheduler::spawn_with_ttbr0("el0", el0_task_entry, proc_idx, ttbr0)
    else {
        let failed = {
            let mut table = PROCESSES.lock();
            let foreground_root = table.foreground_root();
            if table.procs[proc_idx]
                .as_ref()
                .is_some_and(|proc| proc.pid == pid)
            {
                let failed = table.procs[proc_idx].take();
                if let Some(root) = foreground_root {
                    table.set_foreground_leaf(root);
                }
                failed
            } else {
                None
            }
        };
        drop(failed);
        return Err("user: scheduler task slots exhausted");
    };

    {
        let mut table = PROCESSES.lock();
        if let Some(proc) = table.procs[proc_idx].as_mut()
            && proc.pid == pid
        {
            proc.tid = Some(tid);
        }
    }

    Ok(pid)
}

pub fn wait_pid(pid: usize) -> Result<i64, &'static str> {
    loop {
        if !PROC_WAITQ.wait_until(|| {
            let table = PROCESSES.lock();
            if table.has_exit(pid) {
                return true;
            }
            match table.procs.iter().flatten().find(|proc| proc.pid == pid) {
                Some(proc) => proc.completed && !proc.reaping,
                None => true,
            }
        }) {
            return Err("user: wait interrupted");
        }

        let claim = {
            let mut table = PROCESSES.lock();
            if let Some(exit_code) = table.take_exit(pid) {
                return Ok(exit_code);
            }
            let mut found = None;
            let mut exists = false;
            for (idx, slot) in table.procs.iter_mut().enumerate() {
                if let Some(proc) = slot.as_mut()
                    && proc.pid == pid
                {
                    exists = true;
                    if proc.completed && !proc.reaping {
                        proc.reaping = true;
                        found = Some((idx, proc.tid, proc.exit_code.unwrap_or(-1)));
                    }
                    break;
                }
            }
            if !exists {
                return Err("user: unknown pid");
            }
            found
        };

        let Some((proc_idx, tid, exit_code)) = claim else {
            continue;
        };

        if let Some(tid) = tid {
            crate::scheduler::join(tid);
        }

        let reaped = {
            let mut table = PROCESSES.lock();
            if table.procs[proc_idx]
                .as_ref()
                .is_some_and(|proc| proc.pid == pid)
            {
                table.procs[proc_idx].take()
            } else {
                None
            }
        };
        drop(reaped);
        PROC_WAITQ.wake_all();
        return Ok(exit_code);
    }
}

pub fn exec_elf<'a, S: ElfSource<'a>>(source: S) -> Result<i64, &'static str> {
    let path = source.filename();
    let args = path.as_slice();
    let launch = if path.is_some_and(|path| path.strip_prefix("./").unwrap_or(path) == "sh.elf") {
        Launch::InteractiveShell
    } else {
        Launch::Foreground
    };
    let bytes = source.into_elf_bytes()?;
    validate_args(args)?;
    let pid = spawn_process(bytes.as_slice(), path, None, args, launch)?;
    drop(bytes);
    wait_pid(pid)
}

pub fn spawn_elf(filename: &str) -> Result<usize, &'static str> {
    spawn_file(filename, None, None)
}

fn spawn_file(
    filename: &str,
    parent_pid: Option<usize>,
    args: Option<&[&str]>,
) -> Result<usize, &'static str> {
    let default_args = [filename];
    let args = args.unwrap_or(&default_args);
    validate_args(args)?;
    let bytes = crate::fs::read_file(filename)?;
    ensure_reaper_started()?;
    spawn_process(&bytes, Some(filename), parent_pid, args, Launch::Background)
}

fn with_current_fds<T>(op: impl FnOnce(&mut FdTable) -> Result<T, i64>) -> Result<T, i64> {
    let tid = crate::scheduler::current_tid();
    // Each process has one thread. Blocking I/O runs with its table outside PROCESSES.
    let mut fds = PROCESSES
        .lock()
        .by_tid(tid)
        .ok_or(ESRCH)?
        .fds
        .take()
        .expect("current process descriptor table in use");
    let result = op(&mut fds);
    PROCESSES
        .lock()
        .by_tid(tid)
        .expect("missing current process")
        .fds = Some(fds);
    result
}

pub fn sys_mmap(addr_hint: usize, len: usize, prot: u32) -> i64 {
    if len == 0
        || prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0
        || (addr_hint != 0
            && (addr_hint % PAGE_SIZE != 0
                || !(USER_MMAP_BASE..USER_MMAP_LIMIT).contains(&addr_hint)))
    {
        return EINVAL;
    }
    let tid = crate::scheduler::current_tid();
    let mut table = PROCESSES.lock();
    let Some(space) = table.by_tid(tid).and_then(|proc| proc.addr_space.as_mut()) else {
        return ESRCH;
    };
    space.mmap(addr_hint / PAGE_SIZE, len.div_ceil(PAGE_SIZE), prot)
}

pub fn sys_munmap(addr: usize, len: usize) -> i64 {
    if addr % PAGE_SIZE != 0 || !(USER_MMAP_BASE..USER_MMAP_LIMIT).contains(&addr) || len == 0 {
        return EINVAL;
    }
    let count = len.div_ceil(PAGE_SIZE);
    if count > (USER_MMAP_LIMIT - addr) / PAGE_SIZE {
        return EINVAL;
    }

    let tid = crate::scheduler::current_tid();
    let mut table = PROCESSES.lock();
    let Some(space) = table.by_tid(tid).and_then(|proc| proc.addr_space.as_mut()) else {
        return ESRCH;
    };
    space.munmap(addr / PAGE_SIZE, count)
}

#[allow(dead_code, reason = "mprotect handler before syscall wiring")]
pub fn sys_mprotect(addr: usize, len: usize, prot: u32) -> i64 {
    if addr % PAGE_SIZE != 0
        || !(USER_MMAP_BASE..USER_MMAP_LIMIT).contains(&addr)
        || len == 0
        || prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0
    {
        return EINVAL;
    }
    let count = len.div_ceil(PAGE_SIZE);
    if count > (USER_MMAP_LIMIT - addr) / PAGE_SIZE {
        return EINVAL;
    }

    let tid = crate::scheduler::current_tid();
    let mut table = PROCESSES.lock();
    let Some(space) = table.by_tid(tid).and_then(|proc| proc.addr_space.as_mut()) else {
        return ESRCH;
    };
    space.mprotect(addr / PAGE_SIZE, count, prot)
}

pub fn sys_getpid() -> i64 {
    let tid = crate::scheduler::current_tid();
    PROCESSES
        .lock()
        .by_tid(tid)
        .map_or(ESRCH, |proc| proc.pid as i64)
}

#[repr(C)]
#[derive(Default)]
pub struct TimeSpec {
    pub tv_sec: u64,
    pub tv_nsec: u64,
}

const _: () = assert!(size_of::<TimeSpec>() == 16);

#[allow(dead_code, reason = "called by the SVC dispatcher")]
pub fn sys_clock_gettime(out: &mut TimeSpec) -> i64 {
    let now = crate::timer::uptime_ns();
    *out = TimeSpec {
        tv_sec: now / NANOS_PER_SEC,
        tv_nsec: now % NANOS_PER_SEC,
    };
    0
}

#[allow(dead_code, reason = "called by the SVC dispatcher")]
pub fn sys_nanosleep(req: &TimeSpec) -> i64 {
    if req.tv_nsec >= NANOS_PER_SEC {
        return EINVAL;
    }
    let duration = req
        .tv_sec
        .saturating_mul(NANOS_PER_SEC)
        .saturating_add(req.tv_nsec)
        .min(MAX_SLEEP_NS);
    let deadline = crate::timer::uptime_ns().saturating_add(duration);
    let elapsed = crate::scheduler::sleep_until_ns(deadline);
    terminate_if_signaled();
    if elapsed { 0 } else { EINTR }
}

#[repr(C)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub state: u32,
    pub pages: u32,
    pub name_len: u32,
    pub name: [u8; PROC_NAME_SIZE],
}

const _: () = assert!(size_of::<ProcInfo>() == 64);

impl Default for ProcInfo {
    fn default() -> Self {
        Self {
            pid: 0,
            ppid: 0,
            state: 0,
            pages: 0,
            name_len: 0,
            name: [0; PROC_NAME_SIZE],
        }
    }
}

#[allow(dead_code, reason = "called by the SVC dispatcher")]
pub fn sys_procinfo(index: usize, out: &mut ProcInfo) -> i64 {
    loop {
        let (pid, tid, mut info) = {
            let table = PROCESSES.lock();
            let Some(proc) = table
                .procs
                .iter()
                .flatten()
                .filter(|proc| !proc.completed)
                .nth(index)
            else {
                return 0;
            };
            let name = proc.executable_name;
            let name_len = name
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(name.len());
            let pages = proc
                .addr_space
                .as_ref()
                .map_or(0, |space| space.frames.len() + space.mmap_page_count);
            let info = ProcInfo {
                pid: proc.pid as u32,
                ppid: proc.parent_pid.unwrap_or(0) as u32,
                state: 2,
                pages: pages as u32,
                name_len: name_len as u32,
                name,
            };
            (proc.pid, proc.tid, info)
        };
        if let Some(tid) = tid {
            let state = crate::scheduler::task_state(tid);
            if !PROCESSES
                .lock()
                .active(pid)
                .is_some_and(|proc| proc.tid == Some(tid))
            {
                continue;
            }
            info.state = match state {
                Some(ThreadState::Running) => 1,
                Some(ThreadState::Blocked) => 3,
                _ => 2,
            };
        }
        *out = info;
        return 1;
    }
}

#[repr(C)]
#[derive(Default)]
pub struct SysInfo {
    pub uptime_ms: u64,
    pub total_frames: u64,
    pub free_frames: u64,
    pub used_frames: u64,
    pub online_cpus: u64,
}

pub fn sys_sysinfo(out: &mut SysInfo) -> i64 {
    let stats = crate::pmm::stats();
    *out = SysInfo {
        uptime_ms: crate::timer::uptime_ms(),
        total_frames: stats.total_frames as u64,
        free_frames: stats.free_frames as u64,
        used_frames: stats.used_frames as u64,
        online_cpus: crate::smp::online_cpus() as u64,
    };
    0
}

#[repr(C)]
#[derive(Default)]
pub struct NetInfo {
    pub available: u8,
    pub mac: [u8; 6],
    pub _pad: u8,
    pub ip: [u8; 4],
    pub netmask: [u8; 4],
    pub gateway: [u8; 4],
}

const _: () = assert!(size_of::<NetInfo>() == 20);

pub fn sys_netinfo(out: &mut NetInfo) -> i64 {
    *out = NetInfo {
        available: u8::from(crate::net_dev::is_available()),
        mac: crate::net_dev::mac_addr(),
        _pad: 0,
        ip: crate::net::GUEST_IP,
        netmask: crate::net::NETMASK,
        gateway: crate::net::GATEWAY_IP,
    };
    0
}

#[repr(C)]
#[derive(Default)]
pub struct VmStat {
    pub blk_available: u8,
    pub rng_available: u8,
    pub net_available: u8,
    pub console_available: u8,
    pub balloon_available: u8,
    pub _pad: [u8; 3],
    pub console_tx_bytes: u64,
    pub console_tx_batches: u64,
    pub console_rx_bytes: u64,
    pub balloon_inflated_pages: u64,
    pub balloon_target_pages: u32,
    pub _pad2: u32,
}

const _: () = assert!(size_of::<VmStat>() == 48);
const _: () = assert!(core::mem::offset_of!(VmStat, console_tx_bytes) == 8);
const _: () = assert!(core::mem::offset_of!(VmStat, balloon_target_pages) == 40);

pub fn sys_vmstat(out: &mut VmStat) -> i64 {
    let (console_available, console_tx_bytes, console_tx_batches, console_rx_bytes) =
        crate::console_dev::stats();
    let (balloon_available, inflated, balloon_target_pages) = crate::balloon::stats();
    *out = VmStat {
        blk_available: u8::from(crate::blk::is_available()),
        rng_available: u8::from(crate::rng::is_available()),
        net_available: u8::from(crate::net_dev::is_available()),
        console_available: u8::from(console_available),
        balloon_available: u8::from(balloon_available),
        _pad: [0; 3],
        console_tx_bytes,
        console_tx_batches,
        console_rx_bytes,
        balloon_inflated_pages: inflated as u64,
        balloon_target_pages,
        _pad2: 0,
    };
    0
}

pub fn sys_balloon(op: u64, pages: usize) -> i64 {
    if !crate::balloon::is_available() {
        return ENODEV;
    }

    match op {
        0 => crate::balloon::stats().1 as i64,
        1 if (1..=256).contains(&pages) => {
            crate::balloon::inflate(pages).map_or(ENOMEM, |count| count as i64)
        }
        2 if (1..=256).contains(&pages) => {
            crate::balloon::deflate(pages).map_or(EINVAL, |count| count as i64)
        }
        _ => EINVAL,
    }
}

pub fn sys_ping(dst_ip_be: u32, seq: u16, timeout_ms: u64) -> i64 {
    if !crate::net_dev::is_available() {
        return ENODEV;
    }
    let ip = dst_ip_be.to_be_bytes();
    crate::net::ping(ip, seq, timeout_ms.clamp(1, 5000)).map_or(ETIMEDOUT, |ms| ms as i64)
}

pub fn sys_udp_sendto(dst_ip_be: u32, src_port: u16, dst_port: u16, payload: &[u8]) -> i64 {
    if !crate::net_dev::is_available() {
        return ENODEV;
    }
    crate::net::udp_send(dst_ip_be.to_be_bytes(), src_port, dst_port, payload)
        .map_or(EINVAL, |()| payload.len() as i64)
}

pub fn sys_udp_recvfrom(local_port: u16, dst: &mut [u8], meta_out: Option<&mut [u32; 2]>) -> i64 {
    if !crate::net_dev::is_available() {
        return ENODEV;
    }
    crate::net::poll();
    let Some((src_ip, src_port, n)) = crate::net::udp_recv(local_port, dst) else {
        return 0;
    };
    if let Some(meta) = meta_out {
        *meta = [u32::from_be_bytes(src_ip), u32::from(src_port)];
    }
    n as i64
}

pub fn sys_read(fd: usize, buf: &mut [u8]) -> i64 {
    with_current_fds(|fds| match fds.get_mut(fd) {
        Some(FdKind::ConsoleIn) => {
            let mut count = 0;
            while let Some(dst) = buf.get_mut(count) {
                if let Some(byte) = crate::uart::try_read_byte() {
                    *dst = byte;
                    count += 1;
                } else if count == 0 {
                    crate::uart::wait_for_input();
                    if pending_signal().is_some() {
                        return Err(EINTR);
                    }
                } else {
                    break;
                }
            }
            Ok(count)
        }
        Some(FdKind::AegisFile {
            name,
            name_len,
            readable: true,
            offset,
            ..
        }) => {
            let path = core::str::from_utf8(&name[..*name_len]).expect("validated file name");
            let count = crate::fs::read_named_at(path, *offset, buf).map_err(file_errno)?;
            *offset += count;
            Ok(count)
        }
        Some(FdKind::PipeRead(end)) => pipe::read(end, buf),
        _ => Err(EBADF),
    })
    .map_or_else(|errno| errno, |count| count as i64)
}

pub fn sys_write(fd: usize, buf: &[u8]) -> i64 {
    with_current_fds(|fds| match fds.get_mut(fd) {
        Some(FdKind::ConsoleOut) => {
            for &byte in buf {
                crate::uart::write_byte(byte);
            }
            Ok(buf.len())
        }
        Some(FdKind::AegisFile {
            name,
            name_len,
            writable: true,
            append,
            offset,
            ..
        }) => {
            let path = core::str::from_utf8(&name[..*name_len]).expect("validated file name");
            if *append {
                let end = crate::fs::append_at_end(path, buf).map_err(file_errno)?;
                if !buf.is_empty() {
                    *offset = end;
                }
                Ok(buf.len())
            } else {
                let count = crate::fs::write_at(path, *offset, buf).map_err(file_errno)?;
                *offset += count;
                Ok(count)
            }
        }
        Some(FdKind::PipeWrite(end)) => pipe::write(end, buf),
        _ => Err(EBADF),
    })
    .map_or_else(|errno| errno, |count| count as i64)
}

fn file_errno(error: &str) -> i64 {
    match error {
        "fs: file not found" => ENOENT,
        "fs: file too large for available memory" => ENOMEM,
        "fs: invalid filename" | "fs: cannot move directory into itself" => EINVAL,
        "fs: entry already exists" => EEXIST,
        "fs: not a directory" => ENOTDIR,
        "fs: is a directory" => EISDIR,
        "fs: path too long" => ENAMETOOLONG,
        "fs: directory not empty" => ENOTEMPTY,
        "fs: directory full" | "fs: no contiguous space" | "fs: file too large" => ENOSPC,
        _ => EIO,
    }
}

fn current_cwd() -> Result<([u8; 48], usize), i64> {
    let tid = crate::scheduler::current_tid();
    PROCESSES
        .lock()
        .by_tid(tid)
        .map(|proc| (proc.cwd, proc.cwd_len))
        .ok_or(ESRCH)
}

fn resolve_path(cwd: &str, path: &str, out: &mut [u8; 48]) -> Result<usize, i64> {
    if path.is_empty() {
        return Err(ENOENT);
    }
    crate::fs::normalize_path(cwd, path, out).map_err(file_errno)
}

fn with_canonical_path(path: &str, op: impl FnOnce(&str) -> i64) -> i64 {
    let (cwd, cwd_len) = match current_cwd() {
        Ok(cwd) => cwd,
        Err(errno) => return errno,
    };
    let cwd = core::str::from_utf8(&cwd[..cwd_len]).unwrap();
    let mut name = [0; FILE_NAME_SIZE];
    match resolve_path(cwd, path, &mut name) {
        Ok(len) => op(core::str::from_utf8(&name[..len]).unwrap()),
        Err(errno) => errno,
    }
}

pub fn sys_open(path: &str, flags: u32) -> i64 {
    const ACCESS_MODE: u32 = O_WRONLY | O_RDWR;
    if flags & !(ACCESS_MODE | O_CREAT | O_TRUNC | O_APPEND) != 0 {
        return EINVAL;
    }
    let (readable, writable) = match flags & ACCESS_MODE {
        O_RDONLY => (true, false),
        O_WRONLY => (false, true),
        O_RDWR => (true, true),
        _ => return EINVAL,
    };
    let create = flags & O_CREAT != 0;
    let truncate = flags & O_TRUNC != 0;
    if truncate && !writable {
        return EINVAL;
    }

    with_current_fds(|fds| {
        if !fds.has_capacity(1) {
            return Err(EMFILE);
        }
        let (cwd, cwd_len) = current_cwd()?;
        let cwd = core::str::from_utf8(&cwd[..cwd_len]).unwrap();
        let mut name = [0; FILE_NAME_SIZE];
        let name_len = resolve_path(cwd, path, &mut name)?;
        let path = core::str::from_utf8(&name[..name_len]).unwrap();
        crate::fs::open_file(path, create, truncate).map_err(file_errno)?;
        fds.alloc(FdKind::AegisFile {
            name,
            name_len,
            readable,
            writable,
            append: flags & O_APPEND != 0,
            offset: 0,
        })
        .ok_or(EMFILE)
    })
    .map_or_else(|errno| errno, |fd| fd as i64)
}

pub fn sys_unlink(path: &str) -> i64 {
    with_canonical_path(path, |path| {
        crate::fs::remove_file(path).map_or_else(file_errno, |()| 0)
    })
}

pub fn sys_mkdir(path: &str) -> i64 {
    with_canonical_path(path, |path| {
        crate::fs::mkdir(path).map_or_else(file_errno, |()| 0)
    })
}

pub fn sys_rmdir(path: &str) -> i64 {
    with_canonical_path(path, |path| {
        crate::fs::rmdir(path).map_or_else(file_errno, |()| 0)
    })
}

pub fn sys_rename(old_path: &str, new_path: &str) -> i64 {
    with_canonical_path(old_path, |old_path| {
        with_canonical_path(new_path, |new_path| {
            crate::fs::rename(old_path, new_path).map_or_else(file_errno, |()| 0)
        })
    })
}

pub fn sys_chdir(path: &str) -> i64 {
    with_canonical_path(path, |path| {
        if !crate::fs::is_dir(path) {
            return if crate::fs::exists(path) {
                ENOTDIR
            } else {
                ENOENT
            };
        }
        let tid = crate::scheduler::current_tid();
        let mut table = PROCESSES.lock();
        let Some(proc) = table.by_tid(tid) else {
            return ESRCH;
        };
        proc.cwd = ROOT_CWD;
        proc.cwd_len = path.len() + 1;
        proc.cwd[1..proc.cwd_len].copy_from_slice(path.as_bytes());
        0
    })
}

pub fn sys_getcwd(dst: &mut [u8]) -> i64 {
    let (cwd, len) = match current_cwd() {
        Ok(cwd) => cwd,
        Err(errno) => return errno,
    };
    let Some(dst) = dst.get_mut(..len) else {
        return ERANGE;
    };
    dst.copy_from_slice(&cwd[..len]);
    len as i64
}

pub fn sys_readdir(index: usize, name_dst: &mut [u8], size_out: &mut usize) -> i64 {
    with_canonical_path(".", |dir| {
        let mut name = [0; FILE_NAME_SIZE];
        let Some((len, size, _)) = crate::fs::entry_in_dir(dir, index, &mut name) else {
            return 0;
        };
        let Some(dst) = name_dst.get_mut(..len) else {
            return ERANGE;
        };
        dst.copy_from_slice(&name[..len]);
        *size_out = size;
        len as i64
    })
}

pub fn sys_close(fd: usize) -> i64 {
    with_current_fds(|fds| fds.close(fd)).map_or_else(|errno| errno, |()| 0)
}

pub fn sys_dup2(oldfd: usize, newfd: usize) -> i64 {
    with_current_fds(|fds| fds.dup2(oldfd, newfd)).map_or_else(|errno| errno, |fd| fd as i64)
}

pub fn set_entropy_source(fill_bytes: EntropySource) {
    *ENTROPY_SOURCE.lock() = Some(fill_bytes);
}

pub fn sys_getrandom(buf: &mut [u8]) -> i64 {
    let source = *ENTROPY_SOURCE.lock();
    match source {
        Some(fill_bytes) => fill_bytes(buf).map_or(EIO, |()| buf.len() as i64),
        None => ENODEV,
    }
}

pub fn sys_pipe() -> Result<(usize, usize), i64> {
    with_current_fds(|fds| {
        if !fds.has_capacity(2) {
            return Err(EMFILE);
        }
        let (read, write) = PipeHandle::create().ok_or(ENFILE)?;
        let read_fd = fds.alloc(FdKind::PipeRead(read)).expect("free pipe fd");
        let write_fd = fds.alloc(FdKind::PipeWrite(write)).expect("free pipe fd");
        Ok((read_fd, write_fd))
    })
}

pub fn sys_spawn(path: &str) -> i64 {
    spawn_for_current_process(path, None)
}

pub fn sys_spawn_with_args(path: &str, args: &[&str]) -> i64 {
    spawn_for_current_process(path, Some(args))
}

fn spawn_for_current_process(path: &str, args: Option<&[&str]>) -> i64 {
    let tid = crate::scheduler::current_tid();
    let Some((parent_pid, cwd, cwd_len)) = PROCESSES
        .lock()
        .by_tid(tid)
        .map(|proc| (proc.pid, proc.cwd, proc.cwd_len))
    else {
        return ESRCH;
    };
    let cwd = core::str::from_utf8(&cwd[..cwd_len]).unwrap();
    let default_args = [path];
    let args = Some(args.unwrap_or(&default_args));
    let mut name = [0; FILE_NAME_SIZE];
    let fallback = cwd != "/" && !path.contains('/') && !matches!(path, "" | "." | "..");
    let result = match resolve_path(cwd, path, &mut name) {
        Ok(0) => return EISDIR,
        Ok(len) => {
            let name = core::str::from_utf8(&name[..len]).unwrap();
            match spawn_file(name, Some(parent_pid), args) {
                Err("fs: file not found") if fallback => spawn_file(path, Some(parent_pid), args),
                result => result,
            }
        }
        Err(ENAMETOOLONG) if fallback => spawn_file(path, Some(parent_pid), args),
        Err(errno) => return errno,
    };
    match result {
        Ok(pid) => pid as i64,
        Err("user: arguments too large") => E2BIG,
        Err("user: argument contains NUL") => EINVAL,
        Err("user: parent descriptor table unavailable") => ESRCH,
        Err("user: process table full" | "user: scheduler task slots exhausted") => EAGAIN,
        Err("elf: out of physical memory") => ENOMEM,
        Err(error) if error.starts_with("elf:") => ENOEXEC,
        Err(error) => file_errno(error),
    }
}

pub fn sys_waitpid(pid: usize) -> i64 {
    let tid = crate::scheduler::current_tid();
    let mut table = PROCESSES.lock();
    let Some(parent_pid) = table.by_tid(tid).map(|proc| proc.pid) else {
        return ESRCH;
    };
    if !table.has_child(parent_pid, pid) {
        return ECHILD;
    }
    drop(table);
    match wait_pid(pid) {
        Ok(code) => code,
        Err("user: wait interrupted") => EINTR,
        Err(_) => ECHILD,
    }
}
