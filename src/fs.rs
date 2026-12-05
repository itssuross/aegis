use alloc::vec::Vec;

use crate::blk::{self, SECTOR_SIZE};
use crate::sync::IrqSpinLock;

const MAGIC: &[u8; 8] = b"AEGISFS1";
const TOTAL_SECTORS: usize = 512;
const MAX_ENTRIES: usize = 32;
const ENTRY_SIZE: usize = 64;
const NAME_SIZE: usize = 48;
const ENTRY_KIND_FILE: u8 = 0;
const ENTRY_KIND_DIR: u8 = 1;
const ENTRIES_PER_SECTOR: usize = SECTOR_SIZE / ENTRY_SIZE;
const DIRECTORY_START: usize = 1;
const DATA_START: usize = DIRECTORY_START + MAX_ENTRIES / ENTRIES_PER_SECTOR;
const ALLOCATION_SECTORS: usize = 8;

#[derive(Clone, Copy)]
pub struct FileMeta {
    pub entry_idx: usize,
    pub start_sector: usize,
    pub size: usize,
    pub capacity_sectors: usize,
    revision: u64,
}

pub struct FsStats {
    pub total_sectors: usize,
    pub used_sectors: usize,
    pub free_sectors: usize,
    pub active_files: usize,
    pub max_files: usize,
}

#[derive(Clone, Copy)]
struct DirEntry {
    name: [u8; NAME_SIZE],
    kind: u8,
    start_sector: u32,
    size: u32,
    capacity_sectors: u32,
}

impl DirEntry {
    fn new(name: &str, kind: u8) -> Self {
        let mut entry = Self {
            name: [0; NAME_SIZE],
            kind,
            start_sector: 0,
            size: 0,
            capacity_sectors: 0,
        };
        entry.name[..name.len()].copy_from_slice(name.as_bytes());
        entry
    }

    fn decode(bytes: &[u8]) -> Result<Option<Self>, &'static str> {
        match bytes[48] {
            0 if bytes[49..52] == [0; 3] => return Ok(None),
            1 if bytes[50..52] == [0; 2] => {}
            _ => return Err("fs: invalid directory flags"),
        }

        let name = bytes[..NAME_SIZE].try_into().unwrap();
        let entry = Self {
            name,
            kind: bytes[49],
            start_sector: read_u32(bytes, 52),
            size: read_u32(bytes, 56),
            capacity_sectors: read_u32(bytes, 60),
        };
        let name_end = entry.name_len();
        let name =
            core::str::from_utf8(&entry.name[..name_end]).map_err(|_| "fs: invalid filename")?;
        validate_name(name)?;
        if entry.name[name_end..].iter().any(|&byte| byte != 0) {
            return Err("fs: invalid filename padding");
        }
        match entry.kind {
            ENTRY_KIND_FILE => {}
            ENTRY_KIND_DIR
                if entry.start_sector == 0 && entry.size == 0 && entry.capacity_sectors == 0 =>
            {
                return Ok(Some(entry));
            }
            _ => return Err("fs: invalid directory entry type or extent"),
        }

        let start = entry.start_sector as usize;
        let capacity = entry.capacity_sectors as usize;
        if !(DATA_START..TOTAL_SECTORS).contains(&start)
            || !(start - DATA_START).is_multiple_of(ALLOCATION_SECTORS)
            || capacity == 0
            || !capacity.is_multiple_of(ALLOCATION_SECTORS)
            || capacity > TOTAL_SECTORS - start
            || entry.size as usize > capacity * SECTOR_SIZE
        {
            return Err("fs: invalid file extent");
        }
        Ok(Some(entry))
    }

    fn encode(&self, bytes: &mut [u8]) {
        bytes[..NAME_SIZE].copy_from_slice(&self.name);
        bytes[48..52].copy_from_slice(&[1, self.kind, 0, 0]);
        bytes[52..56].copy_from_slice(&self.start_sector.to_le_bytes());
        bytes[56..60].copy_from_slice(&self.size.to_le_bytes());
        bytes[60..64].copy_from_slice(&self.capacity_sectors.to_le_bytes());
    }

    fn name_len(&self) -> usize {
        self.name.iter().position(|&b| b == 0).unwrap_or(NAME_SIZE)
    }

    fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len()]).unwrap()
    }

    fn overlaps(&self, start: usize, capacity: usize) -> bool {
        let own_start = self.start_sector as usize;
        self.kind == ENTRY_KIND_FILE
            && capacity != 0
            && start < own_start + self.capacity_sectors as usize
            && own_start < start + capacity
    }
}

struct Filesystem {
    entries: [Option<DirEntry>; MAX_ENTRIES],
    revisions: [u64; MAX_ENTRIES],
}

static FS: IrqSpinLock<Option<Filesystem>> = IrqSpinLock::new(None);

impl Filesystem {
    fn index(&self, name: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.is_some_and(|entry| entry.name() == name))
    }

    fn meta(&self, entry_idx: usize) -> Option<FileMeta> {
        let entry = self.entries.get(entry_idx)?.as_ref()?;
        if entry.kind != ENTRY_KIND_FILE {
            return None;
        }
        Some(FileMeta {
            entry_idx,
            start_sector: entry.start_sector as usize,
            size: entry.size as usize,
            capacity_sectors: entry.capacity_sectors as usize,
            revision: self.revisions[entry_idx],
        })
    }

    fn file_index(&self, name: &str) -> Result<usize, &'static str> {
        if name.is_empty() {
            return Err("fs: is a directory");
        }
        let index = self.index(name).ok_or("fs: file not found")?;
        if self.entries[index].unwrap().kind == ENTRY_KIND_DIR {
            return Err("fs: is a directory");
        }
        Ok(index)
    }

    fn require_dir(&self, name: &str) -> Result<(), &'static str> {
        if name.is_empty() {
            return Ok(());
        }
        let index = self.index(name).ok_or("fs: file not found")?;
        if self.entries[index].unwrap().kind != ENTRY_KIND_DIR {
            return Err("fs: not a directory");
        }
        Ok(())
    }

    fn allocate(&self, capacity: usize) -> Result<usize, &'static str> {
        let last_start = TOTAL_SECTORS - capacity;
        (DATA_START..=last_start)
            .step_by(ALLOCATION_SECTORS)
            .find(|&start| {
                !self
                    .entries
                    .iter()
                    .flatten()
                    .any(|entry| entry.overlaps(start, capacity))
            })
            .ok_or("fs: no contiguous space")
    }

    fn store_entry(
        &mut self,
        entry_idx: usize,
        entry: Option<DirEntry>,
    ) -> Result<(), &'static str> {
        let sector_idx = entry_idx / ENTRIES_PER_SECTOR;
        let first = sector_idx * ENTRIES_PER_SECTOR;
        let mut entries = [None; ENTRIES_PER_SECTOR];
        entries.copy_from_slice(&self.entries[first..first + ENTRIES_PER_SECTOR]);
        entries[entry_idx - first] = entry;
        write_directory_sector(sector_idx, &entries)?;
        self.entries[entry_idx] = entry;
        self.revisions[entry_idx] = self.revisions[entry_idx].wrapping_add(1);
        Ok(())
    }

    fn update_file(&mut self, name: &str, data: &[u8], append: bool) -> Result<(), &'static str> {
        self.require_dir(parent_and_basename(name).0)?;
        let entry_idx = self
            .index(name)
            .or_else(|| self.entries.iter().position(Option::is_none))
            .ok_or("fs: directory full")?;
        let mut entry = match self.entries[entry_idx] {
            Some(entry) if entry.kind == ENTRY_KIND_DIR => return Err("fs: is a directory"),
            Some(_) if append && data.is_empty() => return Ok(()),
            Some(entry) => entry,
            None => DirEntry::new(name, ENTRY_KIND_FILE),
        };
        if !append {
            entry.size = 0;
        }
        self.write_entry(entry_idx, entry, entry.size as usize, data)?;
        Ok(())
    }

    fn write_entry(
        &mut self,
        entry_idx: usize,
        mut entry: DirEntry,
        offset: usize,
        data: &[u8],
    ) -> Result<usize, &'static str> {
        let end = offset.checked_add(data.len()).ok_or("fs: file too large")?;
        let old_size = entry.size as usize;
        let size = old_size.max(end);
        if size > (TOTAL_SECTORS - DATA_START) * SECTOR_SIZE {
            return Err("fs: file too large");
        }
        let needed = size.div_ceil(ALLOCATION_SECTORS * SECTOR_SIZE).max(1) * ALLOCATION_SECTORS;
        if needed > entry.capacity_sectors as usize {
            let start = self.allocate(needed)?;
            let mut block = [0; SECTOR_SIZE];
            for index in 0..old_size.div_ceil(SECTOR_SIZE) {
                blk::read_sector(u64::from(entry.start_sector) + index as u64, &mut block)?;
                blk::write_sector(start + index, &block)?;
            }
            entry.start_sector = start as u32;
            entry.capacity_sectors = needed as u32;
        }

        let start = entry.start_sector as usize;
        let zeros = [0; SECTOR_SIZE];
        let mut gap = old_size;
        while gap < offset {
            let count = (offset - gap).min(SECTOR_SIZE - gap % SECTOR_SIZE);
            write_extent(start, gap, &zeros[..count])?;
            gap += count;
        }
        write_extent(start, offset, data)?;
        entry.size = size as u32;
        self.store_entry(entry_idx, Some(entry))?;
        Ok(end)
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn validate_name(name: &str) -> Result<(), &'static str> {
    if name.len() >= NAME_SIZE {
        return Err("fs: path too long");
    }
    if name.contains('\0') || name.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Err("fs: invalid filename");
    }
    Ok(())
}

fn parent_and_basename(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn child_suffix<'a>(path: &'a str, parent: &str) -> Option<&'a str> {
    path.strip_prefix(parent)
        .filter(|suffix| suffix.starts_with('/'))
}

fn write_directory_sector(sector: usize, entries: &[Option<DirEntry>]) -> Result<(), &'static str> {
    let mut block = [0; SECTOR_SIZE];
    for (entry, bytes) in entries.iter().zip(block.chunks_exact_mut(ENTRY_SIZE)) {
        if let Some(entry) = entry {
            entry.encode(bytes);
        }
    }
    blk::write_sector(DIRECTORY_START + sector, &block)
}

pub fn normalize_path(cwd: &str, path: &str, out: &mut [u8; 48]) -> Result<usize, &'static str> {
    let cwd = if path.starts_with('/') { "" } else { cwd };
    if path.contains('\0') || cwd.contains('\0') {
        return Err("fs: invalid filename");
    }

    let mut start = NAME_SIZE;
    let mut parents = 0;
    for component in path.rsplit('/').chain(cwd.rsplit('/')) {
        match component {
            "" | "." => {}
            ".." => parents += 1,
            _ if parents != 0 => parents -= 1,
            _ => {
                let separator = usize::from(start != NAME_SIZE);
                if component.len() >= start - separator {
                    return Err("fs: path too long");
                }
                if separator != 0 {
                    start -= 1;
                    out[start] = b'/';
                }
                start -= component.len();
                out[start..start + component.len()].copy_from_slice(component.as_bytes());
            }
        }
    }
    let len = NAME_SIZE - start;
    out.copy_within(start.., 0);
    out[len..].fill(0);
    Ok(len)
}

pub fn init() -> Result<(), &'static str> {
    let mut mounted = FS.lock();
    if mounted.is_some() {
        return Ok(());
    }

    let (_, _, capacity) = blk::info().ok_or("fs: block device unavailable")?;
    let mut block = [0; SECTOR_SIZE];
    blk::read_sector(0, &mut block)?;
    if &block[..8] != MAGIC {
        return Err("fs: invalid AegisFS magic");
    }
    if read_u32(&block, 8) as usize != TOTAL_SECTORS
        || read_u32(&block, 12) as usize != MAX_ENTRIES
        || read_u32(&block, 16) as usize != DATA_START
        || capacity < TOTAL_SECTORS as u64
    {
        return Err("fs: invalid AegisFS geometry");
    }

    let mut fs = Filesystem {
        entries: [None; MAX_ENTRIES],
        revisions: [0; MAX_ENTRIES],
    };
    for sector in DIRECTORY_START..DATA_START {
        blk::read_sector(sector as u64, &mut block)?;
        for (index, bytes) in block.chunks_exact(ENTRY_SIZE).enumerate() {
            if let Some(entry) = DirEntry::decode(bytes)? {
                if fs.entries.iter().flatten().any(|other| {
                    other.name() == entry.name()
                        || other
                            .overlaps(entry.start_sector as usize, entry.capacity_sectors as usize)
                }) {
                    return Err("fs: conflicting directory entries");
                }
                let entry_idx = (sector - DIRECTORY_START) * ENTRIES_PER_SECTOR + index;
                fs.entries[entry_idx] = Some(entry);
            }
        }
    }
    for entry in fs.entries.iter().flatten() {
        fs.require_dir(parent_and_basename(entry.name()).0)?;
    }
    *mounted = Some(fs);
    Ok(())
}

pub fn find(name: &str) -> Option<FileMeta> {
    let mounted = FS.lock();
    let fs = mounted.as_ref()?;
    fs.meta(fs.index(name)?)
}

pub fn entry_at(index: usize, name_out: &mut [u8; 48]) -> Option<(usize, usize)> {
    entry_in_dir("", index, name_out).map(|(len, size, _)| (len, size))
}

pub fn entry_in_dir(
    dir_canonical: &str,
    index: usize,
    name_out: &mut [u8; 48],
) -> Option<(usize, usize, bool)> {
    let mounted = FS.lock();
    let entry = mounted
        .as_ref()?
        .entries
        .iter()
        .flatten()
        .filter(|entry| parent_and_basename(entry.name()).0 == dir_canonical)
        .nth(index)?;
    let basename = parent_and_basename(entry.name()).1;
    name_out.fill(0);
    name_out[..basename.len()].copy_from_slice(basename.as_bytes());
    Some((
        basename.len(),
        entry.size as usize,
        entry.kind == ENTRY_KIND_DIR,
    ))
}

pub fn is_dir(canonical_path: &str) -> bool {
    canonical_path.is_empty()
        || FS
            .lock()
            .as_ref()
            .is_some_and(|fs| fs.require_dir(canonical_path).is_ok())
}

pub fn exists(canonical_path: &str) -> bool {
    canonical_path.is_empty()
        || FS
            .lock()
            .as_ref()
            .is_some_and(|fs| fs.index(canonical_path).is_some())
}

pub fn mkdir(canonical_path: &str) -> Result<(), &'static str> {
    validate_name(canonical_path)?;
    let mut mounted = FS.lock();
    let fs = mounted.as_mut().ok_or("fs: AegisFS not mounted")?;
    if fs.index(canonical_path).is_some() {
        return Err("fs: entry already exists");
    }
    fs.require_dir(parent_and_basename(canonical_path).0)?;
    let index = fs
        .entries
        .iter()
        .position(Option::is_none)
        .ok_or("fs: directory full")?;
    fs.store_entry(index, Some(DirEntry::new(canonical_path, ENTRY_KIND_DIR)))
}

pub fn rmdir(canonical_path: &str) -> Result<(), &'static str> {
    validate_name(canonical_path)?;
    let mut mounted = FS.lock();
    let fs = mounted.as_mut().ok_or("fs: AegisFS not mounted")?;
    fs.require_dir(canonical_path)?;
    if fs
        .entries
        .iter()
        .flatten()
        .any(|entry| child_suffix(entry.name(), canonical_path).is_some())
    {
        return Err("fs: directory not empty");
    }
    fs.store_entry(fs.index(canonical_path).unwrap(), None)
}

pub fn rename(old_canonical: &str, new_canonical: &str) -> Result<(), &'static str> {
    validate_name(old_canonical)?;
    validate_name(new_canonical)?;
    let mut mounted = FS.lock();
    let fs = mounted.as_mut().ok_or("fs: AegisFS not mounted")?;
    let index = fs.index(old_canonical).ok_or("fs: file not found")?;
    if fs.index(new_canonical).is_some() {
        return Err("fs: entry already exists");
    }
    let is_dir = fs.entries[index].unwrap().kind == ENTRY_KIND_DIR;
    if is_dir && child_suffix(new_canonical, old_canonical).is_some() {
        return Err("fs: cannot move directory into itself");
    }
    fs.require_dir(parent_and_basename(new_canonical).0)?;

    let mut entries = fs.entries;
    let mut changed = [false; DATA_START - DIRECTORY_START];
    for (slot, entry) in entries.iter_mut().enumerate() {
        let Some(entry) = entry else { continue };
        let suffix = if slot == index {
            ""
        } else if is_dir {
            let Some(suffix) = child_suffix(entry.name(), old_canonical) else {
                continue;
            };
            suffix
        } else {
            continue;
        };
        let len = new_canonical.len() + suffix.len();
        if len >= NAME_SIZE {
            return Err("fs: path too long");
        }
        let mut name = [0; NAME_SIZE];
        name[..new_canonical.len()].copy_from_slice(new_canonical.as_bytes());
        name[new_canonical.len()..len].copy_from_slice(suffix.as_bytes());
        entry.name = name;
        changed[slot / ENTRIES_PER_SECTOR] = true;
    }

    for (sector, &changed_sector) in changed.iter().enumerate() {
        if !changed_sector {
            continue;
        }
        let first = sector * ENTRIES_PER_SECTOR;
        if let Err(error) =
            write_directory_sector(sector, &entries[first..first + ENTRIES_PER_SECTOR])
        {
            let mut restored = true;
            for (sector, &changed_sector) in changed[..=sector].iter().enumerate() {
                if changed_sector {
                    let first = sector * ENTRIES_PER_SECTOR;
                    restored &= write_directory_sector(
                        sector,
                        &fs.entries[first..first + ENTRIES_PER_SECTOR],
                    )
                    .is_ok();
                }
            }
            if !restored {
                *mounted = None;
                return Err("fs: directory rename rollback failed");
            }
            return Err(error);
        }
    }
    fs.entries = entries;
    Ok(())
}

fn read_extent(meta: &FileMeta, mut offset: usize, dst: &mut [u8]) -> Result<usize, &'static str> {
    let count = dst.len().min(meta.size.saturating_sub(offset));
    let mut dst = &mut dst[..count];
    let mut block = [0; SECTOR_SIZE];

    while !dst.is_empty() {
        let sector = meta.start_sector + offset / SECTOR_SIZE;
        let within = offset % SECTOR_SIZE;
        let chunk = dst.len().min(SECTOR_SIZE - within);
        blk::read_sector(sector as u64, &mut block)?;
        dst[..chunk].copy_from_slice(&block[within..within + chunk]);
        offset += chunk;
        dst = &mut dst[chunk..];
    }
    Ok(count)
}

pub fn read_at(meta: &FileMeta, offset: usize, dst: &mut [u8]) -> Result<usize, &'static str> {
    let mounted = FS.lock();
    let fs = mounted.as_ref().ok_or("fs: AegisFS not mounted")?;
    let current = fs
        .meta(meta.entry_idx)
        .filter(|entry| entry.revision == meta.revision)
        .ok_or("fs: file changed")?;
    read_extent(&current, offset, dst)
}

pub fn read_named_at(name: &str, offset: usize, dst: &mut [u8]) -> Result<usize, &'static str> {
    let mounted = FS.lock();
    let fs = mounted.as_ref().ok_or("fs: AegisFS not mounted")?;
    let index = fs.file_index(name)?;
    read_extent(&fs.meta(index).unwrap(), offset, dst)
}

pub fn read_file(name: &str) -> Result<Vec<u8>, &'static str> {
    if name.is_empty() {
        return Err("fs: invalid filename");
    }
    let mut canonical = [0; NAME_SIZE];
    let len = normalize_path("/", name, &mut canonical)?;
    let name = core::str::from_utf8(&canonical[..len]).unwrap();
    let mounted = FS.lock();
    let fs = mounted.as_ref().ok_or("fs: AegisFS not mounted")?;
    let index = fs.file_index(name)?;
    let meta = fs.meta(index).unwrap();
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(meta.size)
        .map_err(|_| "fs: file too large for available memory")?;
    bytes.resize(meta.size, 0);
    read_extent(&meta, 0, &mut bytes)?;
    Ok(bytes)
}

fn write_extent(start: usize, mut offset: usize, mut data: &[u8]) -> Result<(), &'static str> {
    let mut block = [0; SECTOR_SIZE];
    while !data.is_empty() {
        let sector = start + offset / SECTOR_SIZE;
        let within = offset % SECTOR_SIZE;
        let chunk = data.len().min(SECTOR_SIZE - within);
        if chunk != SECTOR_SIZE {
            blk::read_sector(sector as u64, &mut block)?;
        }
        block[within..within + chunk].copy_from_slice(&data[..chunk]);
        blk::write_sector(sector, &block)?;
        offset += chunk;
        data = &data[chunk..];
    }
    Ok(())
}

fn update_file(name: &str, data: &[u8], append: bool) -> Result<(), &'static str> {
    validate_name(name)?;
    let mut mounted = FS.lock();
    let fs = mounted.as_mut().ok_or("fs: AegisFS not mounted")?;
    fs.update_file(name, data, append)
}

pub fn write_file(name: &str, data: &[u8]) -> Result<(), &'static str> {
    update_file(name, data, false)
}

pub fn append_file(name: &str, data: &[u8]) -> Result<(), &'static str> {
    update_file(name, data, true)
}

pub fn open_file(name: &str, create: bool, truncate: bool) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("fs: is a directory");
    }
    validate_name(name)?;
    let mut mounted = FS.lock();
    let fs = mounted.as_mut().ok_or("fs: AegisFS not mounted")?;
    match fs.index(name) {
        Some(index) if fs.entries[index].unwrap().kind == ENTRY_KIND_DIR => {
            Err("fs: is a directory")
        }
        Some(_) if !truncate => Ok(()),
        None if !create => Err("fs: file not found"),
        _ => fs.update_file(name, &[], false),
    }
}

fn write_existing(name: &str, offset: Option<usize>, data: &[u8]) -> Result<usize, &'static str> {
    let mut mounted = FS.lock();
    let fs = mounted.as_mut().ok_or("fs: AegisFS not mounted")?;
    let index = fs.file_index(name)?;
    let entry = fs.entries[index].unwrap();
    let offset = offset.unwrap_or(entry.size as usize);
    if data.is_empty() {
        return Ok(offset);
    }
    fs.write_entry(index, entry, offset, data)
}

pub fn write_at(name: &str, offset: usize, data: &[u8]) -> Result<usize, &'static str> {
    write_existing(name, Some(offset), data)?;
    Ok(data.len())
}

pub fn append_at_end(name: &str, data: &[u8]) -> Result<usize, &'static str> {
    write_existing(name, None, data)
}

pub fn remove_file(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("fs: is a directory");
    }
    validate_name(name)?;
    let mut mounted = FS.lock();
    let fs = mounted.as_mut().ok_or("fs: AegisFS not mounted")?;
    let index = fs.file_index(name)?;
    fs.store_entry(index, None)
}

pub fn list<F: FnMut(&str, usize)>(mut f: F) {
    let entries = {
        let mounted = FS.lock();
        let Some(fs) = mounted.as_ref() else {
            return;
        };
        fs.entries
    };
    for entry in entries.iter().flatten() {
        f(entry.name(), entry.size as usize);
    }
}

pub fn stats() -> FsStats {
    let mounted = FS.lock();
    let Some(fs) = mounted.as_ref() else {
        return FsStats {
            total_sectors: 0,
            used_sectors: 0,
            free_sectors: 0,
            active_files: 0,
            max_files: 0,
        };
    };

    let mut used_sectors = DATA_START;
    let mut active_files = 0;
    for entry in fs.entries.iter().flatten() {
        used_sectors += entry.capacity_sectors as usize;
        active_files += 1;
    }
    FsStats {
        total_sectors: TOTAL_SECTORS,
        used_sectors,
        free_sectors: TOTAL_SECTORS - used_sectors,
        active_files,
        max_files: MAX_ENTRIES,
    }
}
