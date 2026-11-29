use core::arch::asm;
use core::ptr::{read_volatile, write_volatile};

use crate::platform::{phys_to_virt, virt_to_phys};
use crate::sync::IrqSpinLock;
use crate::virtio::{self, VIRTQ_DESC_F_WRITE, VirtqDesc, VirtqUsedElem};

const VIRTIO_RNG_DEVICE_ID: u32 = 4;
const BUFFER_SIZE: usize = 64;
const QUEUE_SIZE: u32 = 1;
const NO_INTERRUPT: u16 = 1;

const REG_DEVICE_FEATURES: usize = 0x010;
const REG_DEVICE_FEATURES_SEL: usize = 0x014;
const REG_DRIVER_FEATURES: usize = 0x020;
const REG_DRIVER_FEATURES_SEL: usize = 0x024;
const REG_QUEUE_SEL: usize = 0x030;
const REG_QUEUE_NUM_MAX: usize = 0x034;
const REG_QUEUE_NUM: usize = 0x038;
const REG_QUEUE_READY: usize = 0x044;
const REG_QUEUE_NOTIFY: usize = 0x050;
const REG_INTERRUPT_STATUS: usize = 0x060;
const REG_INTERRUPT_ACK: usize = 0x064;
const REG_STATUS: usize = 0x070;
const REG_QUEUE_DESC_LOW: usize = 0x080;
const REG_QUEUE_DRIVER_LOW: usize = 0x090;
const REG_QUEUE_DEVICE_LOW: usize = 0x0a0;

const STATUS_ACKNOWLEDGE: u32 = 1 << 0;
const STATUS_DRIVER: u32 = 1 << 1;
const STATUS_DRIVER_OK: u32 = 1 << 2;
const STATUS_FEATURES_OK: u32 = 1 << 3;
const STATUS_FAILED: u32 = 1 << 7;
const FEATURE_HI_VERSION_1: u32 = 1 << 0; // VIRTIO_F_VERSION_1 (bit 32)

#[repr(C)]
struct Avail {
    flags: u16,
    idx: u16,
    head: u16,
}

#[repr(C)]
struct Used {
    flags: u16,
    idx: u16,
    elem: VirtqUsedElem,
}

#[repr(C, align(16))]
struct Dma {
    desc: VirtqDesc,
    avail: Avail,
    used: Used,
    buffer: [u8; BUFFER_SIZE],
}

static mut DMA: Dma = Dma {
    desc: VirtqDesc {
        addr: 0,
        len: 0,
        flags: 0,
        next: 0,
    },
    avail: Avail {
        flags: NO_INTERRUPT,
        idx: 0,
        head: 0,
    },
    used: Used {
        flags: 0,
        idx: 0,
        elem: VirtqUsedElem { id: 0, len: 0 },
    },
    buffer: [0; BUFFER_SIZE],
};

struct RngDevice {
    base: usize,
    idx: u16,
}

static DEVICE: IrqSpinLock<Option<RngDevice>> = IrqSpinLock::new(None);

#[inline]
fn dsb_sy() {
    // SAFETY: DSB orders the shared-ring accesses and MMIO at EL1.
    unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
}

impl RngDevice {
    fn read_reg(&self, offset: usize) -> u32 {
        // SAFETY: The offset addresses an aligned register in the mapped VirtIO slot.
        unsafe { read_volatile((self.base + offset) as *const u32) }
    }

    fn write_reg(&self, offset: usize, value: u32) {
        // SAFETY: The offset addresses an aligned register in the mapped VirtIO slot.
        unsafe { write_volatile((self.base + offset) as *mut u32, value) };
    }

    fn write_queue_addr(&self, low_reg: usize, virt: usize) {
        let phys = virt_to_phys(virt) as u64;
        self.write_reg(low_reg, phys as u32);
        self.write_reg(low_reg + 4, (phys >> 32) as u32);
    }

    fn request(&mut self, dst: &mut [u8]) -> Result<usize, &'static str> {
        let desc = VirtqDesc {
            // SAFETY: The static buffer resides in direct-mapped RAM.
            addr: virt_to_phys(unsafe { &raw mut DMA.buffer } as usize) as u64,
            len: dst.len() as u32,
            flags: VIRTQ_DESC_F_WRITE,
            next: 0,
        };
        // SAFETY: DEVICE serializes requests and the sole descriptor is free.
        unsafe { write_volatile(&raw mut DMA.desc, desc) };
        dsb_sy();
        self.idx = self.idx.wrapping_add(1);
        // SAFETY: The descriptor is visible before publishing the available index.
        unsafe { write_volatile(&raw mut DMA.avail.idx, self.idx) };
        dsb_sy();
        self.write_reg(REG_QUEUE_NOTIFY, 0);

        // SAFETY: The device publishes completion through the volatile used index.
        while unsafe { read_volatile(&raw const DMA.used.idx) } != self.idx {
            core::hint::spin_loop();
        }
        dsb_sy();
        let pending = self.read_reg(REG_INTERRUPT_STATUS);
        if pending != 0 {
            self.write_reg(REG_INTERRUPT_ACK, pending);
        }

        // SAFETY: The device returned the sole used entry before publishing its index.
        let used = unsafe { read_volatile(&raw const DMA.used.elem) };
        let count = used.len as usize;
        if used.id != 0 || count == 0 || count > dst.len() {
            return Err("rng: invalid completion");
        }

        // SAFETY: The device has relinquished the buffer and count <= dst.len() <= BUFFER_SIZE.
        unsafe {
            let buffer = (&raw const DMA.buffer).cast::<u8>();
            for (index, byte) in dst[..count].iter_mut().enumerate() {
                *byte = read_volatile(buffer.add(index));
            }
        }
        Ok(count)
    }
}

pub fn init() -> Result<(), &'static str> {
    let mut guard = DEVICE.lock();
    if guard.is_some() {
        return Ok(());
    }
    let (_, phys) = virtio::find_device(VIRTIO_RNG_DEVICE_ID).ok_or("rng: device unavailable")?;
    let dev = RngDevice {
        base: phys_to_virt(phys),
        idx: 0,
    };
    dev.write_reg(REG_STATUS, 0);
    dsb_sy();
    dev.write_reg(REG_STATUS, STATUS_ACKNOWLEDGE);
    let mut status = STATUS_ACKNOWLEDGE | STATUS_DRIVER;
    dev.write_reg(REG_STATUS, status);

    dev.write_reg(REG_DEVICE_FEATURES_SEL, 1);
    if dev.read_reg(REG_DEVICE_FEATURES) & FEATURE_HI_VERSION_1 == 0 {
        dev.write_reg(REG_STATUS, status | STATUS_FAILED);
        return Err("rng: missing VIRTIO_F_VERSION_1");
    }
    dev.write_reg(REG_DRIVER_FEATURES_SEL, 0);
    dev.write_reg(REG_DRIVER_FEATURES, 0);
    dev.write_reg(REG_DRIVER_FEATURES_SEL, 1);
    dev.write_reg(REG_DRIVER_FEATURES, FEATURE_HI_VERSION_1);
    status |= STATUS_FEATURES_OK;
    dev.write_reg(REG_STATUS, status);
    if dev.read_reg(REG_STATUS) & STATUS_FEATURES_OK == 0 {
        dev.write_reg(REG_STATUS, status | STATUS_FAILED);
        return Err("rng: features rejected");
    }

    dev.write_reg(REG_QUEUE_SEL, 0);
    if dev.read_reg(REG_QUEUE_READY) != 0 || dev.read_reg(REG_QUEUE_NUM_MAX) < QUEUE_SIZE {
        dev.write_reg(REG_STATUS, status | STATUS_FAILED);
        return Err("rng: queue 0 unavailable");
    }
    dev.write_reg(REG_QUEUE_NUM, QUEUE_SIZE);
    // SAFETY: The static split rings are aligned and reside in direct-mapped RAM.
    unsafe {
        dev.write_queue_addr(REG_QUEUE_DESC_LOW, &raw const DMA.desc as usize);
        dev.write_queue_addr(REG_QUEUE_DRIVER_LOW, &raw const DMA.avail as usize);
        dev.write_queue_addr(REG_QUEUE_DEVICE_LOW, &raw const DMA.used as usize);
    }
    dsb_sy();
    dev.write_reg(REG_QUEUE_READY, 1);
    dsb_sy();
    dev.write_reg(REG_STATUS, status | STATUS_DRIVER_OK);
    dsb_sy();
    *guard = Some(dev);
    Ok(())
}

pub fn is_available() -> bool {
    DEVICE.lock().is_some()
}

pub fn fill_bytes(mut dst: &mut [u8]) -> Result<(), &'static str> {
    let mut guard = DEVICE.lock();
    let dev = guard.as_mut().ok_or("rng: device unavailable")?;
    while !dst.is_empty() {
        let len = dst.len().min(BUFFER_SIZE);
        let count = dev.request(&mut dst[..len])?;
        dst = &mut dst[count..];
    }
    Ok(())
}

pub fn next_u64() -> Result<u64, &'static str> {
    let mut bytes = [0; size_of::<u64>()];
    fill_bytes(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}
