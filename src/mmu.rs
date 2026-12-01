use core::arch::asm;

use crate::platform::{phys_to_virt, virt_to_phys};

const ENTRIES_PER_TABLE: usize = 512;
const TABLE_INDEX_MASK: usize = ENTRIES_PER_TABLE - 1;
const VA_SPACE_SIZE: usize = 1 << 39; // 39-bit VA (T0SZ = 25)
const L1_BLOCK_SIZE: u64 = 1 << 30;

const DESC_TYPE_MASK: u64 = 0b11;
const DESC_BLOCK: u64 = 0b01;
const DESC_TABLE: u64 = 0b11;
const DESC_PAGE: u64 = 0b11; // L3 4 KiB page descriptor
const ADDR_MASK: u64 = 0x0000_FFFF_FFFF_F000; // OA[47:12]
const ATTR_INDX_NORMAL: u64 = 0 << 2;
const ATTR_INDX_DEVICE: u64 = 1 << 2;
const AP_MASK: u64 = 0b11 << 6;
const AP_EL1_RW: u64 = 0b00 << 6;
const AP_EL0_RW: u64 = 0b01 << 6;
const AP_EL0_RO: u64 = 0b11 << 6;
const SH_NON: u64 = 0b00 << 8;
const SH_INNER: u64 = 0b11 << 8;
const AF: u64 = 1 << 10;
const NG: u64 = 1 << 11; // non-global, ASID-tagged TLB entry
pub const PXN: u64 = 1 << 53;
pub const UXN: u64 = 1 << 54;

pub const PROT_NONE: u32 = 0;
pub const PROT_READ: u32 = 1;
pub const PROT_WRITE: u32 = 2;
pub const PROT_EXEC: u32 = 4;

const MAIR_VALUE: u64 = 0x00FF; // Attr0=0xFF (Normal WB-RWA), Attr1=0x00 (Device-nGnRnE)

const TCR_T0SZ: u64 = 25;
const TCR_IRGN0_WBWA: u64 = 0b01 << 8;
const TCR_ORGN0_WBWA: u64 = 0b01 << 10;
const TCR_SH0_INNER: u64 = 0b11 << 12;
const TCR_TG0_4K: u64 = 0b00 << 14;
const TCR_T1SZ: u64 = 25 << 16;
const TCR_IRGN1_WBWA: u64 = 0b01 << 24;
const TCR_ORGN1_WBWA: u64 = 0b01 << 26;
const TCR_SH1_INNER: u64 = 0b11 << 28;
const TCR_TG1_4K: u64 = 0b10 << 30;
const TCR_IPS_40BIT: u64 = 0b010 << 32;
const TCR_AS: u64 = 1 << 36; // 16-bit ASID in TTBR0_EL1[63:48] (A1 = 0)

const TCR_VALUE: u64 = TCR_T0SZ
    | TCR_IRGN0_WBWA
    | TCR_ORGN0_WBWA
    | TCR_SH0_INNER
    | TCR_TG0_4K
    | TCR_T1SZ
    | TCR_IRGN1_WBWA
    | TCR_ORGN1_WBWA
    | TCR_SH1_INNER
    | TCR_TG1_4K
    | TCR_IPS_40BIT
    | TCR_AS;

const SCTLR_M: u64 = 1 << 0;
const SCTLR_C: u64 = 1 << 2;
const SCTLR_I: u64 = 1 << 12;

#[repr(C, align(4096))]
struct RawPageTable {
    entries: [u64; ENTRIES_PER_TABLE],
}

static mut KERNEL_TTBR1_L1: RawPageTable = RawPageTable {
    entries: [0; ENTRIES_PER_TABLE],
};

static mut BOOT_TTBR0_L1: RawPageTable = RawPageTable {
    entries: [0; ENTRIES_PER_TABLE],
};

static EMPTY_TTBR0_L1: RawPageTable = RawPageTable {
    entries: [0; ENTRIES_PER_TABLE],
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PageFlags {
    UserRo,
    UserRw,
    UserRx,
}

impl PageFlags {
    const fn protection(self) -> u32 {
        match self {
            Self::UserRo => PROT_READ,
            Self::UserRw => PROT_READ | PROT_WRITE,
            Self::UserRx => PROT_READ | PROT_EXEC,
        }
    }
}

#[inline]
const fn table_indices(virt: usize) -> (usize, usize, usize) {
    let l1 = (virt >> 30) & TABLE_INDEX_MASK; // VA[38:30]
    let l2 = (virt >> 21) & TABLE_INDEX_MASK; // VA[29:21]
    let l3 = (virt >> 12) & TABLE_INDEX_MASK; // VA[20:12]
    (l1, l2, l3)
}

fn user_page_permissions(prot: u32) -> u64 {
    let access = if prot & PROT_WRITE != 0 {
        AP_EL0_RW
    } else {
        AP_EL0_RO
    };
    let execute = if prot & PROT_EXEC != 0 { 0 } else { UXN };
    let accessed = if prot == PROT_NONE { 0 } else { AF }; // TCR_EL1.HA is clear.
    PXN | access | execute | accessed
}

// SAFETY: `table_phys` must be a valid 4 KiB-aligned table frame in direct-mapped RAM
// and `index < ENTRIES_PER_TABLE`.
#[inline]
unsafe fn read_entry(table_phys: usize, index: usize) -> u64 {
    // SAFETY: Caller guarantees `table_phys` points to a live 512-entry u64 table and `index < 512`.
    unsafe { (phys_to_virt(table_phys) as *const u64).add(index).read() }
}

// SAFETY: `table_phys` must be a valid, exclusively-accessed 4 KiB-aligned table frame
// in direct-mapped RAM and `index < ENTRIES_PER_TABLE`.
#[inline]
unsafe fn write_entry(table_phys: usize, index: usize, value: u64) {
    // SAFETY: Caller guarantees exclusive access to the live 512-entry u64 table and `index < 512`.
    unsafe { (phys_to_virt(table_phys) as *mut u64).add(index).write(value) }
}

pub struct PageTable {
    root_phys: usize,
}

impl PageTable {
    pub fn new() -> Option<Self> {
        let root_phys = crate::pmm::alloc_frame()?;
        Some(Self { root_phys })
    }

    pub fn root_phys(&self) -> usize {
        self.root_phys
    }

    // SAFETY: `table_phys` must be an owned 4 KiB-aligned L1 or L2 table frame in direct-mapped RAM.
    unsafe fn next_table(table_phys: usize, index: usize) -> Result<(usize, bool), &'static str> {
        // SAFETY: Caller owns `table_phys` exclusively and `index < ENTRIES_PER_TABLE`.
        let entry = unsafe { read_entry(table_phys, index) };
        match entry & DESC_TYPE_MASK {
            0 => {
                let next_phys = crate::pmm::alloc_frame().ok_or("mmu: out of physical memory")?;
                Ok((next_phys, true))
            }
            DESC_TABLE => Ok(((entry & ADDR_MASK) as usize, false)),
            _ => Err("mmu: conflicting block descriptor"),
        }
    }

    fn mapped_l3(&self, l1_idx: usize, l2_idx: usize) -> Option<(usize, usize)> {
        // SAFETY: The root table is live and the indices came from table_indices.
        let l1_entry = unsafe { read_entry(self.root_phys, l1_idx) };
        if l1_entry & DESC_TYPE_MASK != DESC_TABLE {
            return None;
        }
        let l2_phys = (l1_entry & ADDR_MASK) as usize;
        // SAFETY: The L1 table descriptor points to a live L2 table.
        let l2_entry = unsafe { read_entry(l2_phys, l2_idx) };
        if l2_entry & DESC_TYPE_MASK != DESC_TABLE {
            return None;
        }
        Some((l2_phys, (l2_entry & ADDR_MASK) as usize))
    }

    pub fn map_4k(
        &mut self,
        virt: usize,
        phys: usize,
        flags: PageFlags,
    ) -> Result<(), &'static str> {
        self.map_user_4k(virt, phys, flags.protection())
    }

    pub fn map_user_4k(&mut self, virt: usize, phys: usize, prot: u32) -> Result<(), &'static str> {
        if (virt & (crate::platform::PAGE_SIZE - 1)) != 0
            || (phys & (crate::platform::PAGE_SIZE - 1)) != 0
        {
            return Err("mmu: unaligned address");
        }
        if virt >= VA_SPACE_SIZE {
            return Err("mmu: virtual address out of range");
        }
        if (phys as u64) & !ADDR_MASK != 0 {
            return Err("mmu: physical address out of range");
        }

        let (l1_idx, l2_idx, l3_idx) = table_indices(virt);
        // SAFETY: `&mut self` grants exclusive access to the page table hierarchy rooted at `root_phys`.
        let (l2_phys, new_l2) = unsafe { Self::next_table(self.root_phys, l1_idx)? };
        // SAFETY: `l2_phys` is an owned L2 table frame belonging to this `PageTable`.
        let (l3_phys, new_l3) = match unsafe { Self::next_table(l2_phys, l2_idx) } {
            Ok(next) => next,
            Err(err) => {
                if new_l2 {
                    crate::pmm::free_frame(l2_phys);
                }
                return Err(err);
            }
        };

        // SAFETY: `l3_phys` is an owned L3 table frame and `l3_idx < ENTRIES_PER_TABLE`.
        let existing = unsafe { read_entry(l3_phys, l3_idx) };
        if (existing & 1) != 0 {
            return Err("mmu: page already mapped");
        }

        let flags = DESC_PAGE | ATTR_INDX_NORMAL | SH_INNER | NG | user_page_permissions(prot);
        // SAFETY: All table frames are owned by `self` and indices are in bounds.
        unsafe {
            write_entry(l3_phys, l3_idx, (phys as u64) | flags);
            if new_l3 {
                write_entry(l2_phys, l2_idx, (l3_phys as u64) | DESC_TABLE);
            }
            if new_l2 {
                write_entry(self.root_phys, l1_idx, (l2_phys as u64) | DESC_TABLE);
            }
        }
        Ok(())
    }

    #[allow(dead_code, reason = "mprotect API before syscall wiring")]
    pub fn protect_4k_asid(&mut self, virt: usize, prot: u32, asid: u16) -> Result<(), &'static str> {
        if virt & (crate::platform::PAGE_SIZE - 1) != 0 || virt >= VA_SPACE_SIZE {
            return Err("mmu: invalid page address");
        }
        let (l1_idx, l2_idx, l3_idx) = table_indices(virt);
        let (_, l3_phys) = self.mapped_l3(l1_idx, l2_idx).ok_or("mmu: page not mapped")?;
        // SAFETY: The L3 table is live and l3_idx is in bounds.
        let entry = unsafe { read_entry(l3_phys, l3_idx) };
        if entry & 1 == 0 {
            return Err("mmu: page not mapped");
        }

        let updated = (entry & !(AP_MASK | UXN | AF)) | user_page_permissions(prot);
        // SAFETY: &mut self exclusively owns the L3 table and l3_idx is in bounds.
        unsafe { write_entry(l3_phys, l3_idx, updated) };
        invalidate_4k_asid(virt, asid);
        Ok(())
    }

    pub fn unmap_4k(&mut self, virt: usize) -> Option<usize> {
        self.unmap_4k_asid(virt, 0)
    }

    pub fn unmap_4k_asid(&mut self, virt: usize, asid: u16) -> Option<usize> {
        if (virt & (crate::platform::PAGE_SIZE - 1)) != 0 || virt >= VA_SPACE_SIZE {
            return None;
        }

        let (l1_idx, l2_idx, l3_idx) = table_indices(virt);
        let (l2_phys, l3_phys) = self.mapped_l3(l1_idx, l2_idx)?;
        // SAFETY: `&mut self` owns `root_phys` and all descendant tables exclusively.
        unsafe {
            let l3_entry = read_entry(l3_phys, l3_idx);
            if (l3_entry & DESC_TYPE_MASK) != DESC_PAGE {
                return None;
            }

            write_entry(l3_phys, l3_idx, 0);
            let empty_l3 = (0..ENTRIES_PER_TABLE).all(|idx| read_entry(l3_phys, idx) & 1 == 0);
            let empty_l2 = if empty_l3 {
                write_entry(l2_phys, l2_idx, 0);
                (0..ENTRIES_PER_TABLE).all(|idx| read_entry(l2_phys, idx) & 1 == 0)
            } else {
                false
            };
            if empty_l2 {
                write_entry(self.root_phys, l1_idx, 0);
            }

            invalidate_4k_asid(virt, asid);
            if empty_l3 {
                flush_asid(asid);
                crate::pmm::free_frame(l3_phys);
            }
            if empty_l2 {
                crate::pmm::free_frame(l2_phys);
            }
            Some((l3_entry & ADDR_MASK) as usize)
        }
    }

    pub fn translate(&self, virt: usize) -> Option<(usize, u64)> {
        if virt >= VA_SPACE_SIZE {
            return None;
        }

        let (l1_idx, l2_idx, l3_idx) = table_indices(virt);
        let (_, l3_phys) = self.mapped_l3(l1_idx, l2_idx)?;
        // SAFETY: The L3 table is live and l3_idx is in bounds.
        let l3_entry = unsafe { read_entry(l3_phys, l3_idx) };
        if l3_entry & DESC_TYPE_MASK != DESC_PAGE {
            return None;
        }

        let phys = ((l3_entry & ADDR_MASK) as usize) | (virt & (crate::platform::PAGE_SIZE - 1));
        Some((phys, l3_entry))
    }
}

impl Drop for PageTable {
    fn drop(&mut self) {
        for l1_idx in 0..ENTRIES_PER_TABLE {
            // SAFETY: `self` owns `root_phys` exclusively during `Drop`.
            let l1_entry = unsafe { read_entry(self.root_phys, l1_idx) };
            if (l1_entry & DESC_TYPE_MASK) != DESC_TABLE {
                continue;
            }
            let l2_phys = (l1_entry & ADDR_MASK) as usize;
            for l2_idx in 0..ENTRIES_PER_TABLE {
                // SAFETY: `l2_phys` is an owned L2 table frame allocated by this `PageTable`.
                let l2_entry = unsafe { read_entry(l2_phys, l2_idx) };
                if (l2_entry & DESC_TYPE_MASK) != DESC_TABLE {
                    continue;
                }
                let l3_phys = (l2_entry & ADDR_MASK) as usize;
                crate::pmm::free_frame(l3_phys);
            }
            crate::pmm::free_frame(l2_phys);
        }
        crate::pmm::free_frame(self.root_phys);
    }
}

pub fn kernel_ttbr0() -> u64 {
    virt_to_phys(&raw const EMPTY_TTBR0_L1 as usize) as u64
}

// SAFETY: `ttbr0` holds the physical base of a live, 4 KiB-aligned L1 table and an ASID in bits [63:48].
pub unsafe fn switch_ttbr0(ttbr0: u64) {
    // SAFETY: Writing `TTBR0_EL1` followed by `isb` activates the target translation table and ASID.
    unsafe {
        asm!(
            "msr ttbr0_el1, {ttbr0}",
            "isb",
            ttbr0 = in(reg) ttbr0,
            options(nostack, preserves_flags),
        );
    }
}

fn invalidate_4k_asid(virt: usize, asid: u16) {
    let operand = (u64::from(asid) << 48) | ((virt as u64 >> 12) & 0x0FFF_FFFF_FFFF);
    // SAFETY: The barriers publish the PTE update and complete the broadcast EL1 invalidation.
    unsafe {
        asm!(
            "dsb ishst",
            "tlbi vae1is, {operand}",
            "dsb ish",
            "isb",
            operand = in(reg) operand,
            options(nostack, preserves_flags),
        );
    }
}

pub fn flush_asid(asid: u16) {
    let operand = (asid as u64) << 48; // ASID[63:48]
    // SAFETY: `tlbi aside1is` invalidates non-global EL1/EL0 TLB entries for `asid` across all cores.
    unsafe {
        asm!(
            "dsb ishst",
            "tlbi aside1is, {asid}",
            "dsb ish",
            "isb",
            asid = in(reg) operand,
            options(nostack, preserves_flags),
        );
    }
}

// SAFETY: Call from the physical EL1 boot trampoline with the MMU off. Core 0 owns
// the zeroed boot tables until it publishes them and starts the secondary cores.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn boot_enable_higher_half_mmu() {
    let ttbr0: usize;
    let ttbr1: usize;
    let mpidr: u64;

    // SAFETY: The physical PC and the linked VMA differ by the same offset as both tables.
    unsafe {
        asm!(
            "adrp {ttbr0}, {boot_table}",
            "add {ttbr0}, {ttbr0}, :lo12:{boot_table}",
            "adrp {ttbr1}, {kernel_table}",
            "add {ttbr1}, {ttbr1}, :lo12:{kernel_table}",
            "mrs {mpidr}, mpidr_el1",
            ttbr0 = out(reg) ttbr0,
            ttbr1 = out(reg) ttbr1,
            mpidr = out(reg) mpidr,
            boot_table = sym BOOT_TTBR0_L1,
            kernel_table = sym KERNEL_TTBR1_L1,
            options(nomem, nostack, preserves_flags),
        );
    }

    if mpidr & 0xff == 0 {
        let ram = L1_BLOCK_SIZE | DESC_BLOCK | ATTR_INDX_NORMAL | AP_EL1_RW | SH_INNER | AF | UXN;
        let device = DESC_BLOCK | ATTR_INDX_DEVICE | AP_EL1_RW | SH_NON | AF | PXN | UXN;
        let boot_table = ttbr0 as *mut u64;
        let kernel_table = ttbr1 as *mut u64;
        // SAFETY: Core 0 exclusively owns both 512-entry tables before enabling translation.
        unsafe {
            boot_table.add(1).write_volatile(ram);
            kernel_table.write_volatile(device);
            kernel_table.add(1).write_volatile(ram);
        }
    }

    // SAFETY: TTBR0 maps the executing physical trampoline and stack, and TTBR1 maps their
    // higher-half aliases. The barrier publishes the descriptors before enabling translation.
    unsafe {
        asm!(
            "dsb sy",
            "msr mair_el1, {mair}",
            "msr tcr_el1, {tcr}",
            "msr ttbr0_el1, {ttbr0}",
            "msr ttbr1_el1, {ttbr1}",
            "isb",
            "tlbi vmalle1",
            "dsb ish",
            "isb",
            "mrs {tmp}, sctlr_el1",
            "orr {tmp}, {tmp}, {flags}",
            "msr sctlr_el1, {tmp}",
            "isb",
            mair = in(reg) MAIR_VALUE,
            tcr = in(reg) TCR_VALUE,
            ttbr0 = in(reg) ttbr0,
            ttbr1 = in(reg) ttbr1,
            flags = in(reg) SCTLR_M | SCTLR_C | SCTLR_I,
            tmp = out(reg) _,
            options(nostack, preserves_flags),
        );
    }
}

pub fn init() {
    assert!(is_enabled(), "MMU failed to enable");
}

// SAFETY: This core must be executing at EL1 with its PC, stack, and vectors mapped by TTBR1.
pub unsafe fn drop_boot_identity_map() {
    // SAFETY: The empty L1 table is static, aligned, and used with ASID 0.
    unsafe {
        switch_ttbr0(kernel_ttbr0());
        asm!(
            "tlbi vmalle1is",
            "dsb ish",
            "isb",
            options(nostack, preserves_flags),
        );
    }
}

// SAFETY: The secondary core must have entered the higher half with its stack and vectors.
pub unsafe fn init_secondary() {
    // SAFETY: The trampoline has moved all live addresses on this core to TTBR1.
    unsafe {
        drop_boot_identity_map();
    }
}

pub fn is_enabled() -> bool {
    let sctlr: u64;
    // SAFETY: Reading `SCTLR_EL1` is valid at EL1 on AArch64 with no side effects.
    unsafe {
        asm!("mrs {}, sctlr_el1", out(reg) sctlr, options(nomem, nostack, preserves_flags));
    }
    sctlr & SCTLR_M != 0
}
