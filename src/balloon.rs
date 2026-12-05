use core::arch::asm;
use core::ptr::{read_volatile, write_volatile};

use crate::platform::{PAGE_SHIFT, phys_to_virt, virt_to_phys};
use crate::pmm;
use crate::sync::IrqSpinLock;
use crate::virtio::{self, QUEUE_SIZE, SplitVirtqueue, VirtqDesc};

const DEVICE_ID: u32 = 5;
const INFLATE_QUEUE: usize = 0;
const DEFLATE_QUEUE: usize = 1;
const MAX_BALLOON_PAGES: usize = 1024;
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
const REG_CONFIG_NUM_PAGES: usize = 0x100;
const REG_CONFIG_ACTUAL: usize = 0x104;

const STATUS_ACKNOWLEDGE: u32 = 1 << 0;
const STATUS_DRIVER: u32 = 1 << 1;
const STATUS_DRIVER_OK: u32 = 1 << 2;
const STATUS_FEATURES_OK: u32 = 1 << 3;
const STATUS_FAILED: u32 = 1 << 7;
const FEATURE_MUST_TELL_HOST: u32 = 1 << 0;
const FEATURE_HI_VERSION_1: u32 = 1 << 0; // VIRTIO_F_VERSION_1 (bit 32)

static mut RINGS: [SplitVirtqueue; 2] = [const { SplitVirtqueue::zeroed() }; 2];
static mut PFNS: [u32; MAX_BALLOON_PAGES] = [0; MAX_BALLOON_PAGES];
static DEVICE: IrqSpinLock<Option<BalloonDevice>> = IrqSpinLock::new(None);

struct BalloonDevice {
    base: usize,
    indices: [u16; 2],
    frames: [usize; MAX_BALLOON_PAGES],
    inflated: usize,
}

fn dsb_sy() {
    // SAFETY: DSB orders the shared-ring accesses and MMIO at EL1.
    unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
}

impl BalloonDevice {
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

    fn start(&self) -> Result<(), &'static str> {
        self.write_reg(REG_STATUS, 0);
        dsb_sy();
        self.write_reg(REG_STATUS, STATUS_ACKNOWLEDGE);
        let mut status = STATUS_ACKNOWLEDGE | STATUS_DRIVER;
        self.write_reg(REG_STATUS, status);

        self.write_reg(REG_DEVICE_FEATURES_SEL, 1);
        if self.read_reg(REG_DEVICE_FEATURES) & FEATURE_HI_VERSION_1 == 0 {
            return Err("balloon: missing VIRTIO_F_VERSION_1");
        }
        self.write_reg(REG_DEVICE_FEATURES_SEL, 0);
        let features = self.read_reg(REG_DEVICE_FEATURES) & FEATURE_MUST_TELL_HOST;
        self.write_reg(REG_DRIVER_FEATURES_SEL, 0);
        self.write_reg(REG_DRIVER_FEATURES, features);
        self.write_reg(REG_DRIVER_FEATURES_SEL, 1);
        self.write_reg(REG_DRIVER_FEATURES, FEATURE_HI_VERSION_1);
        status |= STATUS_FEATURES_OK;
        self.write_reg(REG_STATUS, status);
        if self.read_reg(REG_STATUS) & STATUS_FEATURES_OK == 0 {
            return Err("balloon: features rejected");
        }

        for index in [INFLATE_QUEUE, DEFLATE_QUEUE] {
            self.write_reg(REG_QUEUE_SEL, index as u32);
            if self.read_reg(REG_QUEUE_READY) != 0
                || self.read_reg(REG_QUEUE_NUM_MAX) < QUEUE_SIZE as u32
            {
                return Err("balloon: split queue unavailable");
            }
            self.write_reg(REG_QUEUE_NUM, QUEUE_SIZE as u32);
            // SAFETY: DEVICE serializes setup and the rings are static, aligned RAM.
            unsafe {
                let ring = (&raw mut RINGS).cast::<SplitVirtqueue>().add(index);
                write_volatile(&raw mut (*ring).avail.flags, NO_INTERRUPT);
                self.write_queue_addr(REG_QUEUE_DESC_LOW, &raw const (*ring).desc as usize);
                self.write_queue_addr(REG_QUEUE_DRIVER_LOW, &raw const (*ring).avail as usize);
                self.write_queue_addr(REG_QUEUE_DEVICE_LOW, &raw const (*ring).used as usize);
            }
            dsb_sy();
            self.write_reg(REG_QUEUE_READY, 1);
        }
        self.write_reg(REG_STATUS, status | STATUS_DRIVER_OK);
        dsb_sy();
        self.write_reg(REG_CONFIG_ACTUAL, 0);
        Ok(())
    }

    fn submit(&mut self, index: usize, start: usize, end: usize) {
        let frames = &self.frames[start..end];
        let mut avail = self.indices[index];
        // SAFETY: DEVICE serializes both queues. Descriptor 0 and PFNS remain reserved
        // until the device returns the sole outstanding submission.
        unsafe {
            let pfns = (&raw mut PFNS).cast::<u32>();
            for (i, &phys) in frames.iter().enumerate() {
                write_volatile(pfns.add(i), ((phys >> PAGE_SHIFT) as u32).to_le());
            }
            let ring = (&raw mut RINGS).cast::<SplitVirtqueue>().add(index);
            write_volatile(
                (&raw mut (*ring).desc).cast::<VirtqDesc>(),
                VirtqDesc {
                    addr: virt_to_phys(pfns as usize) as u64,
                    len: (frames.len() * size_of::<u32>()) as u32,
                    flags: 0,
                    next: 0,
                },
            );
            let slot = avail as usize % QUEUE_SIZE;
            write_volatile((&raw mut (*ring).avail.ring).cast::<u16>().add(slot), 0);
            dsb_sy();
            avail = avail.wrapping_add(1);
            write_volatile(&raw mut (*ring).avail.idx, avail);
            dsb_sy();
            self.write_reg(REG_QUEUE_NOTIFY, index as u32);

            while read_volatile(&raw const (*ring).used.idx) != avail {
                core::hint::spin_loop();
            }
            dsb_sy();
        }
        self.indices[index] = avail;
        let pending = self.read_reg(REG_INTERRUPT_STATUS);
        if pending != 0 {
            self.write_reg(REG_INTERRUPT_ACK, pending);
        }
    }
}

pub fn init() -> Result<(), &'static str> {
    let mut device = DEVICE.lock();
    if device.is_some() {
        return Ok(());
    }
    let (_, phys) = virtio::find_device(DEVICE_ID).ok_or("balloon: device unavailable")?;
    let dev = BalloonDevice {
        base: phys_to_virt(phys),
        indices: [0; 2],
        frames: [0; MAX_BALLOON_PAGES],
        inflated: 0,
    };
    if let Err(error) = dev.start() {
        dev.write_reg(REG_STATUS, dev.read_reg(REG_STATUS) | STATUS_FAILED);
        return Err(error);
    }
    *device = Some(dev);
    Ok(())
}

pub fn is_available() -> bool {
    DEVICE.lock().is_some()
}

pub fn inflate(pages: usize) -> Result<usize, &'static str> {
    let mut device = DEVICE.lock();
    let dev = device.as_mut().ok_or("balloon: device unavailable")?;
    let start = dev.inflated;
    let mut end = start;
    let limit = start + pages.min(MAX_BALLOON_PAGES - start);
    for frame in &mut dev.frames[start..limit] {
        let Some(phys) = pmm::alloc_frame() else {
            break;
        };
        *frame = phys;
        end += 1;
    }
    if start != end {
        dev.submit(INFLATE_QUEUE, start, end);
        dev.inflated = end;
        dev.write_reg(REG_CONFIG_ACTUAL, end as u32);
    }
    Ok(end - start)
}

pub fn deflate(pages: usize) -> Result<usize, &'static str> {
    let mut device = DEVICE.lock();
    let dev = device.as_mut().ok_or("balloon: device unavailable")?;
    let end = dev.inflated;
    let start = end.saturating_sub(pages);
    if start != end {
        dev.submit(DEFLATE_QUEUE, start, end);
        dev.inflated = start;
        dev.write_reg(REG_CONFIG_ACTUAL, start as u32);
        for &phys in &dev.frames[start..end] {
            pmm::free_frame(phys);
        }
    }
    Ok(end - start)
}

pub fn stats() -> (bool, usize, u32) {
    DEVICE.lock().as_ref().map_or((false, 0, 0), |dev| {
        (true, dev.inflated, dev.read_reg(REG_CONFIG_NUM_PAGES))
    })
}
