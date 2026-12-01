use core::sync::atomic::{AtomicU64, Ordering};

use crate::net_dev::{self, MAX_FRAME_LEN};
use crate::scheduler::sleep_ms;
use crate::sync::IrqSpinLock;
use crate::timer::uptime_ms;
use crate::virtio::QUEUE_SIZE;

pub const GUEST_IP: [u8; 4] = [10, 0, 2, 15];
pub const NETMASK: [u8; 4] = [255, 255, 255, 0];
pub const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];
pub const MAX_UDP_PAYLOAD: usize = 512;

const ETH_LEN: usize = 14;
const IPV4_LEN: usize = 20;
const ICMP_LEN: usize = 8;
const UDP_LEN: usize = 8;
const ARP_LEN: usize = 28;
const ETH_IPV4: u16 = 0x0800;
const ETH_ARP: u16 = 0x0806;
const ARP_REQUEST: u16 = 1;
const ARP_REPLY: u16 = 2;
const BROADCAST_MAC: [u8; 6] = [0xff; 6];
const IP_ICMP: u8 = 1;
const IP_UDP: u8 = 17;
const ECHO_ID: u16 = 0xAE01;
const ECHO_SIZE: usize = ICMP_LEN + 56;
const ARP_RETRIES: u64 = 3;
const ARP_RETRY_MS: u64 = 250;
const ARP_CACHE_MS: u64 = 60_000;
const POLL_MS: u64 = 10;

#[derive(Clone, Copy)]
struct ArpEntry {
    ip: [u8; 4],
    mac: [u8; 6],
    learned_at: u64,
}

struct ArpCache {
    entries: [Option<ArpEntry>; 8],
    next: usize,
}

impl ArpCache {
    fn remember(&mut self, ip: [u8; 4], mac: [u8; 6]) {
        let entry = Some(ArpEntry {
            ip,
            mac,
            learned_at: uptime_ms(),
        });
        if let Some(slot) = self
            .entries
            .iter_mut()
            .find(|slot| slot.is_some_and(|e| e.ip == ip))
        {
            *slot = entry;
        } else {
            self.entries[self.next] = entry;
            self.next = (self.next + 1) % self.entries.len();
        }
    }

    fn lookup(&self, ip: [u8; 4]) -> Option<[u8; 6]> {
        let now = uptime_ms();
        self.entries.iter().flatten().find_map(|entry| {
            (entry.ip == ip && now.saturating_sub(entry.learned_at) < ARP_CACHE_MS)
                .then_some(entry.mac)
        })
    }
}

static ARP_CACHE: IrqSpinLock<ArpCache> = IrqSpinLock::new(ArpCache {
    entries: [None; 8],
    next: 0,
});
static POLLER: IrqSpinLock<()> = IrqSpinLock::new(());

struct PendingEcho {
    ip: [u8; 4],
    seq: u16,
    token: [u8; 8],
    received_at: Option<u64>,
}

static PENDING_ECHO: IrqSpinLock<Option<PendingEcho>> = IrqSpinLock::new(None);
static ECHO_TOKEN: AtomicU64 = AtomicU64::new(0);

struct UdpDatagram {
    ip: [u8; 4],
    src_port: u16,
    dst_port: u16,
    len: usize,
    payload: [u8; MAX_UDP_PAYLOAD],
}

const UDP_SLOTS: usize = 4;

struct UdpRx {
    slots: [UdpDatagram; UDP_SLOTS],
    head: usize,
    len: usize,
}

impl UdpRx {
    fn push(&mut self, ip: [u8; 4], src_port: u16, dst_port: u16, payload: &[u8]) {
        if self.len == UDP_SLOTS || payload.len() > MAX_UDP_PAYLOAD {
            return;
        }
        let slot = &mut self.slots[(self.head + self.len) % UDP_SLOTS];
        slot.ip = ip;
        slot.src_port = src_port;
        slot.dst_port = dst_port;
        slot.len = payload.len();
        slot.payload[..payload.len()].copy_from_slice(payload);
        self.len += 1;
    }

    fn pop(&mut self, dst_port: u16, out: &mut [u8]) -> Option<([u8; 4], u16, usize)> {
        let offset = (0..self.len)
            .find(|&i| self.slots[(self.head + i) % UDP_SLOTS].dst_port == dst_port)?;
        let slot = &self.slots[(self.head + offset) % UDP_SLOTS];
        let len = slot.len.min(out.len());
        out[..len].copy_from_slice(&slot.payload[..len]);
        let result = (slot.ip, slot.src_port, len);
        for i in (1..=offset).rev() {
            self.slots
                .swap((self.head + i) % UDP_SLOTS, (self.head + i - 1) % UDP_SLOTS);
        }
        self.head = (self.head + 1) % UDP_SLOTS;
        self.len -= 1;
        Some(result)
    }
}

static UDP_RX: IrqSpinLock<UdpRx> = IrqSpinLock::new(UdpRx {
    slots: [const {
        UdpDatagram {
            ip: [0; 4],
            src_port: 0,
            dst_port: 0,
            len: 0,
            payload: [0; MAX_UDP_PAYLOAD],
        }
    }; UDP_SLOTS],
    head: 0,
    len: 0,
});

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn write_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

fn checksum_sum(bytes: &[u8]) -> u32 {
    let words = bytes.chunks_exact(2);
    let tail = words
        .remainder()
        .first()
        .map_or(0, |&byte| u32::from(byte) << 8);
    words.fold(tail, |sum, word| sum + u32::from(read_u16(word, 0)))
}

fn finish_checksum(mut sum: u32) -> u16 {
    while sum > u16::MAX as u32 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn checksum(bytes: &[u8]) -> u16 {
    finish_checksum(checksum_sum(bytes))
}

fn udp_checksum(src: [u8; 4], dst: [u8; 4], datagram: &[u8]) -> u16 {
    finish_checksum(
        checksum_sum(&src)
            + checksum_sum(&dst)
            + u32::from(IP_UDP)
            + datagram.len() as u32
            + checksum_sum(datagram),
    )
}

fn write_ethernet(frame: &mut [u8], dst: [u8; 6], ether_type: u16) {
    frame[..6].copy_from_slice(&dst);
    frame[6..12].copy_from_slice(&net_dev::mac_addr());
    write_u16(frame, 12, ether_type);
}

fn send_arp(
    op: u16,
    dst: [u8; 6],
    target_mac: [u8; 6],
    target_ip: [u8; 4],
) -> Result<(), &'static str> {
    let mut frame = [0; ETH_LEN + ARP_LEN];
    write_ethernet(&mut frame, dst, ETH_ARP);
    let arp = &mut frame[ETH_LEN..];
    write_u16(arp, 0, 1);
    write_u16(arp, 2, ETH_IPV4);
    arp[4..6].copy_from_slice(&[6, 4]);
    write_u16(arp, 6, op);
    arp[8..14].copy_from_slice(&net_dev::mac_addr());
    arp[14..18].copy_from_slice(&GUEST_IP);
    arp[18..24].copy_from_slice(&target_mac);
    arp[24..28].copy_from_slice(&target_ip);
    net_dev::send_frame(&frame)
}

fn handle_arp(src_mac: [u8; 6], arp: &[u8]) {
    if arp.len() < ARP_LEN
        || read_u16(arp, 0) != 1
        || read_u16(arp, 2) != ETH_IPV4
        || arp[4..6] != [6, 4]
        || arp[8..14] != src_mac
        || arp[24..28] != GUEST_IP
    {
        return;
    }
    let op = read_u16(arp, 6);
    if op != ARP_REQUEST && (op != ARP_REPLY || arp[18..24] != net_dev::mac_addr()) {
        return;
    }
    let sender_ip = [arp[14], arp[15], arp[16], arp[17]];
    if sender_ip != [0; 4] && sender_ip != GUEST_IP {
        ARP_CACHE.lock().remember(sender_ip, src_mac);
    }
    if op == ARP_REQUEST {
        let _ = send_arp(ARP_REPLY, src_mac, src_mac, sender_ip);
    }
}

fn resolve(dst_ip: [u8; 4], deadline: u64) -> Result<[u8; 6], &'static str> {
    let on_subnet = (0..4).all(|i| (dst_ip[i] & NETMASK[i]) == (GUEST_IP[i] & NETMASK[i]));
    let next_hop = if on_subnet { dst_ip } else { GATEWAY_IP };
    if let Some(mac) = ARP_CACHE.lock().lookup(next_hop) {
        return Ok(mac);
    }
    for _ in 0..ARP_RETRIES {
        let now = uptime_ms();
        if now >= deadline {
            break;
        }
        send_arp(ARP_REQUEST, BROADCAST_MAC, [0; 6], next_hop)?;
        let retry_at = now.saturating_add(ARP_RETRY_MS).min(deadline);
        loop {
            poll();
            if let Some(mac) = ARP_CACHE.lock().lookup(next_hop) {
                return Ok(mac);
            }
            if uptime_ms() >= retry_at {
                break;
            }
            sleep_ms(POLL_MS);
        }
    }
    Err("ARP resolution timed out")
}

fn write_ipv4(frame: &mut [u8], dst_mac: [u8; 6], dst_ip: [u8; 4], protocol: u8) {
    write_ethernet(frame, dst_mac, ETH_IPV4);
    let len = frame.len() - ETH_LEN;
    let header = &mut frame[ETH_LEN..ETH_LEN + IPV4_LEN];
    header.fill(0);
    header[0] = 0x45;
    write_u16(header, 2, len as u16);
    write_u16(header, 6, 0x4000); // DF
    header[8] = 64;
    header[9] = protocol;
    header[12..16].copy_from_slice(&GUEST_IP);
    header[16..20].copy_from_slice(&dst_ip);
    let sum = checksum(header);
    write_u16(header, 10, sum);
}

fn handle_icmp(frame: &mut [u8], src_ip: [u8; 4], src_mac: [u8; 6]) {
    let icmp = &mut frame[ETH_LEN + IPV4_LEN..];
    if icmp.len() < ICMP_LEN || icmp[1] != 0 || checksum(icmp) != 0 {
        return;
    }
    match icmp[0] {
        8 => {
            icmp[0] = 0;
            write_u16(icmp, 2, 0);
            let sum = checksum(icmp);
            write_u16(icmp, 2, sum);
            write_ipv4(frame, src_mac, src_ip, IP_ICMP);
            let _ = net_dev::send_frame(frame);
        }
        0 if icmp.len() == ECHO_SIZE && read_u16(icmp, 4) == ECHO_ID => {
            let mut pending = PENDING_ECHO.lock();
            if let Some(echo) = pending.as_mut()
                && echo.ip == src_ip
                && echo.seq == read_u16(icmp, 6)
                && echo.token == icmp[ICMP_LEN..ICMP_LEN + 8]
                && echo.received_at.is_none()
            {
                echo.received_at = Some(uptime_ms());
            }
        }
        _ => {}
    }
}

fn handle_udp(src_ip: [u8; 4], udp: &[u8]) {
    if udp.len() < UDP_LEN
        || read_u16(udp, 4) as usize != udp.len()
        || (read_u16(udp, 6) != 0 && udp_checksum(src_ip, GUEST_IP, udp) != 0)
    {
        return;
    }
    UDP_RX
        .lock()
        .push(src_ip, read_u16(udp, 0), read_u16(udp, 2), &udp[UDP_LEN..]);
}

fn handle_ipv4(frame: &mut [u8], src_mac: [u8; 6]) {
    if frame.len() < ETH_LEN + IPV4_LEN {
        return;
    }
    let ip = &frame[ETH_LEN..];
    let len = read_u16(ip, 2) as usize;
    if ip[0] != 0x45
        || !(IPV4_LEN..=ip.len()).contains(&len)
        || ip[8] == 0
        || read_u16(ip, 6) & !0x4000 != 0
        || ip[16..20] != GUEST_IP
        || checksum(&ip[..IPV4_LEN]) != 0
    {
        return;
    }
    let src_ip = [ip[12], ip[13], ip[14], ip[15]];
    match ip[9] {
        IP_ICMP => handle_icmp(&mut frame[..ETH_LEN + len], src_ip, src_mac),
        IP_UDP => handle_udp(src_ip, &ip[IPV4_LEN..len]),
        _ => {}
    }
}

pub fn poll() {
    let mut frame = [0; MAX_FRAME_LEN];
    for _ in 0..QUEUE_SIZE {
        let _poller = POLLER.lock();
        let Some(len) = net_dev::recv_frame(&mut frame) else {
            break;
        };
        if len < ETH_LEN || (frame[..6] != net_dev::mac_addr() && frame[..6] != BROADCAST_MAC) {
            continue;
        }
        let mut src_mac = [0; 6];
        src_mac.copy_from_slice(&frame[6..12]);
        if src_mac[0] & 1 != 0 || src_mac == [0; 6] {
            continue;
        }
        match read_u16(&frame, 12) {
            ETH_ARP => handle_arp(src_mac, &frame[ETH_LEN..len]),
            ETH_IPV4 => handle_ipv4(&mut frame[..len], src_mac),
            _ => {}
        }
    }
}

pub fn ping(dst_ip: [u8; 4], seq: u16, timeout_ms: u64) -> Result<u64, &'static str> {
    if !net_dev::is_available() {
        return Err("net: device unavailable");
    }
    let deadline = uptime_ms().saturating_add(timeout_ms);
    let dst_mac = resolve(dst_ip, deadline)?;
    let token = ECHO_TOKEN.fetch_add(1, Ordering::Relaxed).to_be_bytes();
    {
        let mut pending = PENDING_ECHO.lock();
        if pending.is_some() {
            return Err("ping already in progress");
        }
        *pending = Some(PendingEcho {
            ip: dst_ip,
            seq,
            token,
            received_at: None,
        });
    }

    let mut frame = [0; ETH_LEN + IPV4_LEN + ECHO_SIZE];
    write_ipv4(&mut frame, dst_mac, dst_ip, IP_ICMP);
    let icmp = &mut frame[ETH_LEN + IPV4_LEN..];
    icmp[0] = 8;
    write_u16(icmp, 4, ECHO_ID);
    write_u16(icmp, 6, seq);
    icmp[ICMP_LEN..ICMP_LEN + token.len()].copy_from_slice(&token);
    let sum = checksum(icmp);
    write_u16(icmp, 2, sum);

    let sent_at = uptime_ms();
    let result = if sent_at >= deadline {
        Err("echo reply timed out")
    } else {
        net_dev::send_frame(&frame).and_then(|()| {
            loop {
                poll();
                let received_at = PENDING_ECHO
                    .lock()
                    .as_ref()
                    .and_then(|echo| echo.received_at);
                if let Some(received_at) = received_at.filter(|&ms| ms <= deadline) {
                    break Ok(received_at.saturating_sub(sent_at));
                }
                if uptime_ms() >= deadline {
                    break Err("echo reply timed out");
                }
                sleep_ms(POLL_MS);
            }
        })
    };
    *PENDING_ECHO.lock() = None;
    result
}

pub fn udp_send(
    dst_ip: [u8; 4],
    src_port: u16,
    dst_port: u16,
    payload: &[u8],
) -> Result<(), &'static str> {
    if !net_dev::is_available() {
        return Err("net: device unavailable");
    }
    if payload.len() > MAX_UDP_PAYLOAD {
        return Err("UDP payload too large");
    }
    let deadline = uptime_ms().saturating_add(ARP_RETRIES * ARP_RETRY_MS);
    let dst_mac = resolve(dst_ip, deadline)?;
    let mut frame = [0; ETH_LEN + IPV4_LEN + UDP_LEN + MAX_UDP_PAYLOAD];
    let frame = &mut frame[..ETH_LEN + IPV4_LEN + UDP_LEN + payload.len()];
    write_ipv4(frame, dst_mac, dst_ip, IP_UDP);
    let udp = &mut frame[ETH_LEN + IPV4_LEN..];
    write_u16(udp, 0, src_port);
    write_u16(udp, 2, dst_port);
    write_u16(udp, 4, udp.len() as u16);
    udp[UDP_LEN..].copy_from_slice(payload);
    let sum = udp_checksum(GUEST_IP, dst_ip, udp);
    write_u16(udp, 6, if sum == 0 { u16::MAX } else { sum });
    net_dev::send_frame(frame)
}

pub fn udp_recv(dst_port: u16, out: &mut [u8]) -> Option<([u8; 4], u16, usize)> {
    poll();
    UDP_RX.lock().pop(dst_port, out)
}

pub fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut parts = s.split('.');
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
