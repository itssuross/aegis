use core::arch::asm;
use core::ptr::{read_volatile, write_volatile};

use crate::platform::{phys_to_virt, virt_to_phys};
use crate::sync::IrqSpinLock;
use crate::virtio::{
    self, QUEUE_SIZE, SplitVirtqueue, VIRTQ_DESC_F_WRITE, VirtqDesc, VirtqUsedElem,
};

const DEVICE_ID: u32 = 1;
const RX_QUEUE: u32 = 0;
const TX_QUEUE: u32 = 1;
const BUFFER_SIZE: usize = 2048;
const HEADER_LEN: usize = 12; // VIRTIO_F_VERSION_1 includes num_buffers.
pub const MAX_FRAME_LEN: usize = BUFFER_SIZE - HEADER_LEN;
const DEFAULT_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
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
const REG_CONFIG_GENERATION: usize = 0x0fc;
const REG_CONFIG_MAC: usize = 0x100;

const STATUS_ACKNOWLEDGE: u32 = 1 << 0;
const STATUS_DRIVER: u32 = 1 << 1;
const STATUS_DRIVER_OK: u32 = 1 << 2;
const STATUS_FEATURES_OK: u32 = 1 << 3;
const STATUS_FAILED: u32 = 1 << 7;
const FEATURE_MAC: u32 = 1 << 5;
const FEATURE_HI_VERSION_1: u32 = 1 << 0; // VIRTIO_F_VERSION_1 (bit 32)

type Buffer = [u8; BUFFER_SIZE];

static mut RX_RING: SplitVirtqueue = SplitVirtqueue::zeroed();
static mut TX_RING: SplitVirtqueue = SplitVirtqueue::zeroed();
static mut RX_BUFFERS: [Buffer; QUEUE_SIZE] = [[0; BUFFER_SIZE]; QUEUE_SIZE];
static mut TX_BUFFERS: [Buffer; QUEUE_SIZE] = [[0; BUFFER_SIZE]; QUEUE_SIZE];
static DEVICE: IrqSpinLock<Option<NetDevice>> = IrqSpinLock::new(None);

#[derive(Default)]
struct QueueIndices {
    avail: u16,
    used: u16,
}

impl QueueIndices {
    // SAFETY: The caller holds DEVICE and owns the descriptor being posted.
    unsafe fn post(&mut self, ring: *mut SplitVirtqueue, id: u16) {
        let slot = self.avail as usize % QUEUE_SIZE;
        // SAFETY: The driver owns the available ring and slot is in bounds.
        unsafe { write_volatile((&raw mut (*ring).avail.ring).cast::<u16>().add(slot), id) };
        dsb_sy();
        self.avail = self.avail.wrapping_add(1);
        // SAFETY: The ring entry and descriptor are visible before the index changes.
        unsafe { write_volatile(&raw mut (*ring).avail.idx, self.avail) };
        dsb_sy();
    }

    // SAFETY: The caller holds DEVICE and ring points to the corresponding static queue.
    unsafe fn completion(&mut self, ring: *const SplitVirtqueue) -> Option<VirtqUsedElem> {
        // SAFETY: The device publishes its completions through the used index.
        if unsafe { read_volatile(&raw const (*ring).used.idx) } == self.used {
            return None;
        }
        dsb_sy();
        let slot = self.used as usize % QUEUE_SIZE;
        self.used = self.used.wrapping_add(1);
        // SAFETY: The device published the used entry before the index and slot is in bounds.
        Some(unsafe {
            read_volatile(
                (&raw const (*ring).used.ring)
                    .cast::<VirtqUsedElem>()
                    .add(slot),
            )
        })
    }
}

struct NetDevice {
    base: usize,
    mac: [u8; 6],
    rx: QueueIndices,
    tx: QueueIndices,
    tx_free: u16,
}

#[inline]
fn dsb_sy() {
    // SAFETY: DSB orders shared-ring accesses and MMIO at EL1.
    unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
}

impl NetDevice {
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

    fn read_mac(&self) -> [u8; 6] {
        loop {
            let generation = self.read_reg(REG_CONFIG_GENERATION);
            let mac = core::array::from_fn(|i| {
                // SAFETY: The negotiated MAC field consists of six MMIO bytes.
                unsafe { read_volatile((self.base + REG_CONFIG_MAC + i) as *const u8) }
            });
            if self.read_reg(REG_CONFIG_GENERATION) == generation {
                return mac;
            }
        }
    }

    // SAFETY: The caller holds DEVICE and ring points to the static queue for index.
    unsafe fn configure_queue(
        &self,
        index: u32,
        ring: *mut SplitVirtqueue,
    ) -> Result<(), &'static str> {
        self.write_reg(REG_QUEUE_SEL, index);
        if self.read_reg(REG_QUEUE_READY) != 0
            || self.read_reg(REG_QUEUE_NUM_MAX) < QUEUE_SIZE as u32
        {
            return Err("net: split queue unavailable");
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
            return Err("net: missing VIRTIO_F_VERSION_1");
        }
        self.write_reg(REG_DEVICE_FEATURES_SEL, 0);
        let features = self.read_reg(REG_DEVICE_FEATURES) & FEATURE_MAC;
        self.write_reg(REG_DRIVER_FEATURES_SEL, 0);
        self.write_reg(REG_DRIVER_FEATURES, features);
        self.write_reg(REG_DRIVER_FEATURES_SEL, 1);
        self.write_reg(REG_DRIVER_FEATURES, FEATURE_HI_VERSION_1);

        status |= STATUS_FEATURES_OK;
        self.write_reg(REG_STATUS, status);
        if self.read_reg(REG_STATUS) & STATUS_FEATURES_OK == 0 {
            return Err("net: features rejected");
        }
        if features & FEATURE_MAC != 0 {
            self.mac = self.read_mac();
        }

        // SAFETY: DEVICE is locked and the queues are static. DMA starts at DRIVER_OK.
        unsafe {
            self.configure_queue(RX_QUEUE, &raw mut RX_RING)?;
            self.configure_queue(TX_QUEUE, &raw mut TX_RING)?;
            let buffers = (&raw mut RX_BUFFERS).cast::<Buffer>();
            let descs = (&raw mut RX_RING.desc).cast::<VirtqDesc>();
            for id in 0..QUEUE_SIZE {
                write_volatile(
                    descs.add(id),
                    VirtqDesc {
                        addr: virt_to_phys(buffers.add(id) as usize) as u64,
                        len: BUFFER_SIZE as u32,
                        flags: VIRTQ_DESC_F_WRITE,
                        next: 0,
                    },
                );
                self.rx.post(&raw mut RX_RING, id as u16);
            }
        }
        self.write_reg(REG_STATUS, status | STATUS_DRIVER_OK);
        dsb_sy();
        self.write_reg(REG_QUEUE_NOTIFY, RX_QUEUE);
        Ok(())
    }
}

pub fn init() -> Result<(), &'static str> {
    let mut device = DEVICE.lock();
    if device.is_some() {
        return Ok(());
    }
    let (_, phys) = virtio::find_device(DEVICE_ID).ok_or("net: device unavailable")?;
    let mut dev = NetDevice {
        base: phys_to_virt(phys),
        mac: DEFAULT_MAC,
        rx: QueueIndices::default(),
        tx: QueueIndices::default(),
        tx_free: ((1u32 << QUEUE_SIZE) - 1) as u16,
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

pub fn mac_addr() -> [u8; 6] {
    DEVICE.lock().as_ref().map_or(DEFAULT_MAC, |dev| dev.mac)
}

pub fn send_frame(frame: &[u8]) -> Result<(), &'static str> {
    if frame.is_empty() || frame.len() > MAX_FRAME_LEN {
        return Err("net: invalid frame length");
    }
    let mut device = DEVICE.lock();
    let dev = device.as_mut().ok_or("net: device unavailable")?;

    // SAFETY: DEVICE serializes submissions and completions, and only free buffers are written.
    unsafe {
        for _ in 0..QUEUE_SIZE {
            let Some(used) = dev.tx.completion(&raw const TX_RING) else {
                break;
            };
            if (used.id as usize) < QUEUE_SIZE {
                dev.tx_free |= 1 << used.id;
            }
        }
        if dev.tx_free == 0 {
            return Err("net: TX queue full");
        }

        let id = dev.tx_free.trailing_zeros() as usize;
        dev.tx_free &= !(1 << id);
        let buffer = (&raw mut TX_BUFFERS).cast::<Buffer>().add(id);
        let len = HEADER_LEN + frame.len();
        let packet = &mut (&mut *buffer)[..len];
        packet[..HEADER_LEN].fill(0);
        packet[HEADER_LEN..].copy_from_slice(frame);
        write_volatile(
            (&raw mut TX_RING.desc).cast::<VirtqDesc>().add(id),
            VirtqDesc {
                addr: virt_to_phys(buffer as usize) as u64,
                len: len as u32,
                flags: 0,
                next: 0,
            },
        );
        dev.tx.post(&raw mut TX_RING, id as u16);
    }
    dev.write_reg(REG_QUEUE_NOTIFY, TX_QUEUE);
    Ok(())
}

pub fn recv_frame(buf: &mut [u8]) -> Option<usize> {
    let mut device = DEVICE.lock();
    let dev = device.as_mut()?;
    for _ in 0..QUEUE_SIZE {
        // SAFETY: DEVICE serializes RX consumption and the used entry returns ownership.
        unsafe {
            let used = dev.rx.completion(&raw const RX_RING)?;
            let id = used.id as usize;
            if id >= QUEUE_SIZE {
                continue;
            }
            let len = (used.len as usize).saturating_sub(HEADER_LEN);
            let fits = len != 0 && len <= MAX_FRAME_LEN && len <= buf.len();
            if fits {
                let buffer = (&raw const RX_BUFFERS)
                    .cast::<Buffer>()
                    .add(id)
                    .cast::<u8>();
                core::ptr::copy_nonoverlapping(buffer.add(HEADER_LEN), buf.as_mut_ptr(), len);
            }
            dev.rx.post(&raw mut RX_RING, id as u16);
            dev.write_reg(REG_QUEUE_NOTIFY, RX_QUEUE);
            if fits {
                return Some(len);
            }
        }
    }
    None
}
