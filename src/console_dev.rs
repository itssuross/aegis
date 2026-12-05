use core::arch::asm;
use core::ptr::{copy_nonoverlapping, read_volatile, write_volatile};

use crate::platform::{phys_to_virt, virt_to_phys};
use crate::sync::IrqSpinLock;
use crate::virtio::{
    self, QUEUE_SIZE, SplitVirtqueue, VIRTQ_DESC_F_WRITE, VirtqDesc, VirtqUsedElem,
};

const DEVICE_ID: u32 = 3;
const RX_QUEUE: u32 = 0;
const TX_QUEUE: u32 = 1;
const RX_COUNT: usize = 8;
const BUFFER_SIZE: usize = 512;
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

type Buffer = [u8; BUFFER_SIZE];

static mut RX_RING: SplitVirtqueue = SplitVirtqueue::zeroed();
static mut TX_RING: SplitVirtqueue = SplitVirtqueue::zeroed();
static mut RX_BUFFERS: [Buffer; RX_COUNT] = [[0; BUFFER_SIZE]; RX_COUNT];
static mut TX_BUFFERS: [Buffer; QUEUE_SIZE] = [[0; BUFFER_SIZE]; QUEUE_SIZE];
static DEVICE: IrqSpinLock<Option<ConsoleDevice>> = IrqSpinLock::new(None);

fn dsb_sy() {
    // SAFETY: DSB orders the shared-ring accesses and MMIO at EL1.
    unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
}

#[derive(Default)]
struct QueueIndices {
    avail: u16,
    used: u16,
}

impl QueueIndices {
    // SAFETY: DEVICE is locked and the driver owns the descriptor at id.
    unsafe fn push(&mut self, ring: *mut SplitVirtqueue, id: u16) {
        let slot = self.avail as usize % QUEUE_SIZE;
        // SAFETY: The driver owns the available ring and slot is in bounds.
        unsafe { write_volatile((&raw mut (*ring).avail.ring).cast::<u16>().add(slot), id) };
        self.avail = self.avail.wrapping_add(1);
    }

    // SAFETY: DEVICE is locked and all entries up to avail have been written.
    unsafe fn publish(&self, ring: *mut SplitVirtqueue) {
        dsb_sy();
        // SAFETY: The driver owns the available index and prior writes have been ordered.
        unsafe { write_volatile(&raw mut (*ring).avail.idx, self.avail) };
        dsb_sy();
    }

    // SAFETY: DEVICE is locked and ring points to the corresponding static queue.
    unsafe fn completion(&mut self, ring: *const SplitVirtqueue) -> Option<VirtqUsedElem> {
        // SAFETY: The device publishes completions through the used index.
        if unsafe { read_volatile(&raw const (*ring).used.idx) } == self.used {
            return None;
        }
        dsb_sy();
        let slot = self.used as usize % QUEUE_SIZE;
        self.used = self.used.wrapping_add(1);
        // SAFETY: The device published the used entry before changing the index.
        Some(unsafe {
            read_volatile(
                (&raw const (*ring).used.ring)
                    .cast::<VirtqUsedElem>()
                    .add(slot),
            )
        })
    }
}

struct ReceiveBuffer {
    id: usize,
    offset: usize,
    len: usize,
}

struct ConsoleDevice {
    base: usize,
    rx: QueueIndices,
    tx: QueueIndices,
    tx_free: u16,
    reading: Option<ReceiveBuffer>,
    tx_bytes: u64,
    tx_batches: u64,
    rx_bytes: u64,
}

impl ConsoleDevice {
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

    // SAFETY: DEVICE is locked and ring points to the static queue for index.
    unsafe fn configure_queue(
        &self,
        index: u32,
        ring: *mut SplitVirtqueue,
    ) -> Result<(), &'static str> {
        self.write_reg(REG_QUEUE_SEL, index);
        if self.read_reg(REG_QUEUE_READY) != 0
            || self.read_reg(REG_QUEUE_NUM_MAX) < QUEUE_SIZE as u32
        {
            return Err("console: split queue unavailable");
        }
        self.write_reg(REG_QUEUE_NUM, QUEUE_SIZE as u32);
        // SAFETY: The rings reside in aligned, direct-mapped static RAM.
        unsafe {
            write_volatile(&raw mut (*ring).avail.flags, NO_INTERRUPT);
            self.write_queue_addr(REG_QUEUE_DESC_LOW, &raw const (*ring).desc as usize);
            self.write_queue_addr(REG_QUEUE_DRIVER_LOW, &raw const (*ring).avail as usize);
            self.write_queue_addr(REG_QUEUE_DEVICE_LOW, &raw const (*ring).used as usize);
        }
        dsb_sy();
        self.write_reg(REG_QUEUE_READY, 1);
        Ok(())
    }

    fn start(&mut self) -> Result<(), &'static str> {
        self.write_reg(REG_STATUS, 0);
        dsb_sy();
        self.write_reg(REG_STATUS, STATUS_ACKNOWLEDGE);
        let mut status = STATUS_ACKNOWLEDGE | STATUS_DRIVER;
        self.write_reg(REG_STATUS, status);

        self.write_reg(REG_DEVICE_FEATURES_SEL, 1);
        if self.read_reg(REG_DEVICE_FEATURES) & FEATURE_HI_VERSION_1 == 0 {
            return Err("console: missing VIRTIO_F_VERSION_1");
        }
        self.write_reg(REG_DRIVER_FEATURES_SEL, 0);
        self.write_reg(REG_DRIVER_FEATURES, 0);
        self.write_reg(REG_DRIVER_FEATURES_SEL, 1);
        self.write_reg(REG_DRIVER_FEATURES, FEATURE_HI_VERSION_1);
        status |= STATUS_FEATURES_OK;
        self.write_reg(REG_STATUS, status);
        if self.read_reg(REG_STATUS) & STATUS_FEATURES_OK == 0 {
            return Err("console: features rejected");
        }

        // SAFETY: DEVICE is locked, and the device cannot access the queues before DRIVER_OK.
        unsafe {
            self.configure_queue(RX_QUEUE, &raw mut RX_RING)?;
            self.configure_queue(TX_QUEUE, &raw mut TX_RING)?;
            let buffers = (&raw mut RX_BUFFERS).cast::<Buffer>();
            let descs = (&raw mut RX_RING.desc).cast::<VirtqDesc>();
            for id in 0..RX_COUNT {
                write_volatile(
                    descs.add(id),
                    VirtqDesc {
                        addr: virt_to_phys(buffers.add(id) as usize) as u64,
                        len: BUFFER_SIZE as u32,
                        flags: VIRTQ_DESC_F_WRITE,
                        next: 0,
                    },
                );
                self.rx.push(&raw mut RX_RING, id as u16);
            }
            self.rx.publish(&raw mut RX_RING);
        }
        self.write_reg(REG_STATUS, status | STATUS_DRIVER_OK);
        dsb_sy();
        self.write_reg(REG_QUEUE_NOTIFY, RX_QUEUE);
        Ok(())
    }

    fn recycle_rx(&mut self, id: usize) {
        // SAFETY: DEVICE is locked and this RX buffer is no longer in use by either side.
        unsafe {
            self.rx.push(&raw mut RX_RING, id as u16);
            self.rx.publish(&raw mut RX_RING);
        }
        self.write_reg(REG_QUEUE_NOTIFY, RX_QUEUE);
    }

    fn receive_buffer(&mut self) -> Option<ReceiveBuffer> {
        for _ in 0..RX_COUNT {
            // SAFETY: DEVICE serializes completions from the static RX ring.
            let used = unsafe { self.rx.completion(&raw const RX_RING) }?;
            let id = used.id as usize;
            let len = used.len as usize;
            if id >= RX_COUNT {
                continue;
            }
            if (1..=BUFFER_SIZE).contains(&len) {
                return Some(ReceiveBuffer { id, offset: 0, len });
            }
            self.recycle_rx(id);
        }
        None
    }
}

pub fn init() -> Result<(), &'static str> {
    let mut device = DEVICE.lock();
    if device.is_some() {
        return Ok(());
    }
    let (_, phys) = virtio::find_device(DEVICE_ID).ok_or("console: device unavailable")?;
    let mut dev = ConsoleDevice {
        base: phys_to_virt(phys),
        rx: QueueIndices::default(),
        tx: QueueIndices::default(),
        tx_free: ((1u32 << QUEUE_SIZE) - 1) as u16,
        reading: None,
        tx_bytes: 0,
        tx_batches: 0,
        rx_bytes: 0,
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

pub fn write_bytes(data: &[u8]) -> usize {
    let mut device = DEVICE.lock();
    let Some(dev) = device.as_mut() else {
        return 0;
    };

    let mut written = 0;
    // SAFETY: DEVICE serializes TX ownership. Only free buffers and descriptors are modified.
    unsafe {
        for _ in 0..QUEUE_SIZE {
            let Some(used) = dev.tx.completion(&raw const TX_RING) else {
                break;
            };
            if (used.id as usize) < QUEUE_SIZE {
                dev.tx_free |= 1 << used.id;
            }
        }
        for chunk in data.chunks(BUFFER_SIZE) {
            if dev.tx_free == 0 {
                break;
            }
            let id = dev.tx_free.trailing_zeros() as usize;
            dev.tx_free &= !(1 << id);
            let buffer = (&raw mut TX_BUFFERS).cast::<Buffer>().add(id).cast::<u8>();
            copy_nonoverlapping(chunk.as_ptr(), buffer, chunk.len());
            write_volatile(
                (&raw mut TX_RING.desc).cast::<VirtqDesc>().add(id),
                VirtqDesc {
                    addr: virt_to_phys(buffer as usize) as u64,
                    len: chunk.len() as u32,
                    flags: 0,
                    next: 0,
                },
            );
            dev.tx.push(&raw mut TX_RING, id as u16);
            written += chunk.len();
            dev.tx_batches += 1;
        }
        if written != 0 {
            dev.tx.publish(&raw mut TX_RING);
            dev.write_reg(REG_QUEUE_NOTIFY, TX_QUEUE);
            dev.tx_bytes += written as u64;
        }
    }
    written
}

pub fn read_byte() -> Option<u8> {
    let mut device = DEVICE.lock();
    let dev = device.as_mut()?;
    if dev.reading.is_none() {
        dev.reading = dev.receive_buffer();
    }
    let buffer = dev.reading.as_mut()?;
    // SAFETY: The used entry returned ownership and the offset is within the completed buffer.
    let byte = unsafe {
        let ptr = (&raw const RX_BUFFERS)
            .cast::<Buffer>()
            .add(buffer.id)
            .cast::<u8>();
        read_volatile(ptr.add(buffer.offset))
    };
    buffer.offset += 1;
    dev.rx_bytes += 1;
    if buffer.offset == buffer.len {
        let id = buffer.id;
        dev.reading = None;
        dev.recycle_rx(id);
    }
    Some(byte)
}

pub fn stats() -> (bool, u64, u64, u64) {
    DEVICE.lock().as_ref().map_or((false, 0, 0, 0), |dev| {
        (true, dev.tx_bytes, dev.tx_batches, dev.rx_bytes)
    })
}
