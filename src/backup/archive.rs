//! Deflate-compressed and ZIP64-capable ZIP container for hrrdarr backups, with backward-compatible
//! reading of legacy stored (uncompressed, non-ZIP64) backups. Standard tools can list and extract
//! produced archives, while the reader enforces a strict allow-listed layout: contiguous local
//! records, central directory, optional ZIP64 end records, and end record without comment,
//! encryption, data descriptors, or unknown extra fields.
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use std::io::{self, Read, Seek, SeekFrom, Write};

/// Hard ceiling for backup archives and extracted databases (64 GiB with ZIP64).
pub(crate) const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024 * 1024;
const LOCAL: u32 = 0x0403_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;
const ZIP64_END: u32 = 0x0606_4b50;
const ZIP64_LOCATOR: u32 = 0x0706_4b50;
const ZIP64_EXTRA_TAG: u16 = 0x0001;
const LOCAL_LEN: u64 = 30;
const CENTRAL_LEN: usize = 46;
const END_LEN: u64 = 22;
const ZIP64_END_LEN: u64 = 56;
const ZIP64_LOCATOR_LEN: u64 = 20;
const LOCAL_ZIP64_EXTRA_LEN: u16 = 20;
const NEEDED_DEFLATE: u16 = 20;
const NEEDED_ZIP64: u16 = 45;
pub(crate) const METHOD_STORED: u16 = 0;
pub(crate) const METHOD_DEFLATE: u16 = 8;
const MAX_ENTRIES: usize = 8;
const MAX_NAME: usize = 64;
const CHUNK: usize = 64 * 1024;
/// Reserve a 20-byte local ZIP64 extra field whenever uncompressed size approaches 4 GiB so
/// incompressible data cannot overflow the 32-bit local compressed-size field.
const ZIP64_RESERVE_THRESHOLD: u64 = (u32::MAX as u64) - 16 * 1024 * 1024;
const MAX_CENTRAL_DIR_BYTES: u64 = (CENTRAL_LEN + MAX_NAME + 32) as u64 * MAX_ENTRIES as u64;

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// CRC-32 (IEEE 802.3), as required by the ZIP entry records.
#[derive(Clone)]
pub(crate) struct Crc32(u32);
impl Crc32 {
    pub(crate) fn new() -> Self {
        Self(0xFFFF_FFFF)
    }
    pub(crate) fn update(&mut self, bytes: &[u8]) {
        let mut c = self.0;
        for byte in bytes {
            c = CRC_TABLE[((c ^ u32::from(*byte)) & 0xff) as usize] ^ (c >> 8);
        }
        self.0 = c;
    }
    pub(crate) fn finish(&self) -> u32 {
        !self.0
    }
}

#[derive(Debug)]
pub(crate) enum ArchiveError {
    Invalid(&'static str),
    Io(io::Error),
}
impl From<io::Error> for ArchiveError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            Self::Invalid("truncated archive")
        } else {
            Self::Io(error)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompressionMode {
    Deflate,
    #[allow(dead_code)]
    Stored,
}

/// DOS date/time (UTC) for the entry records; clamped to the format's 1980 epoch.
fn dos_time(unix: i64) -> (u16, u16) {
    use chrono::{Datelike, Timelike};
    let Some(t) = chrono::DateTime::from_timestamp(unix.max(315_532_800), 0) else {
        return (0, 0x21);
    };
    let year = (t.year() - 1980).clamp(0, 127) as u16;
    let time = ((t.hour() as u16) << 11) | ((t.minute() as u16) << 5) | (t.second() as u16 / 2);
    let date = (year << 9) | ((t.month() as u16) << 5) | t.day() as u16;
    (time, date)
}

struct LimitedWriter<'a, W: Write> {
    out: &'a mut W,
    offset: &'a mut u64,
    limit: u64,
}
impl<W: Write> Write for LimitedWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let next = self
            .offset
            .checked_add(buf.len() as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::FileTooLarge, "archive size overflow"))?;
        if next > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "backup archive size limit reached",
            ));
        }
        self.out.write_all(buf)?;
        *self.offset = next;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

struct Written {
    name: String,
    crc: u32,
    method: u16,
    compressed_size: u64,
    uncompressed_size: u64,
    offset: u64,
    local_zip64: bool,
}

fn build_local_header(
    name: &str,
    time: (u16, u16),
    method: u16,
    crc: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    zip64: bool,
) -> Vec<u8> {
    let extra_len = if zip64 { LOCAL_ZIP64_EXTRA_LEN } else { 0 };
    let needed = if zip64 { NEEDED_ZIP64 } else { NEEDED_DEFLATE };
    let comp32 = if zip64 {
        u32::MAX
    } else {
        compressed_size as u32
    };
    let uncomp32 = if zip64 {
        u32::MAX
    } else {
        uncompressed_size as u32
    };
    let mut header = Vec::with_capacity(LOCAL_LEN as usize + name.len() + usize::from(extra_len));
    header.extend_from_slice(&LOCAL.to_le_bytes());
    header.extend_from_slice(&needed.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes()); // flags
    header.extend_from_slice(&method.to_le_bytes());
    header.extend_from_slice(&time.0.to_le_bytes());
    header.extend_from_slice(&time.1.to_le_bytes());
    header.extend_from_slice(&crc.to_le_bytes());
    header.extend_from_slice(&comp32.to_le_bytes());
    header.extend_from_slice(&uncomp32.to_le_bytes());
    header.extend_from_slice(&(name.len() as u16).to_le_bytes());
    header.extend_from_slice(&extra_len.to_le_bytes());
    header.extend_from_slice(name.as_bytes());
    if zip64 {
        header.extend_from_slice(&ZIP64_EXTRA_TAG.to_le_bytes());
        header.extend_from_slice(&16u16.to_le_bytes());
        header.extend_from_slice(&uncompressed_size.to_le_bytes());
        header.extend_from_slice(&compressed_size.to_le_bytes());
    }
    header
}

/// Streams entries whose uncompressed size and CRC are known before writing; compresses with
/// raw deflate by default and automatically switches to ZIP64 when sizes or offsets reach 4 GiB.
pub(crate) struct Writer<W: Write + Seek> {
    out: W,
    offset: u64,
    limit: u64,
    entries: Vec<Written>,
    time: (u16, u16),
    mode: CompressionMode,
    force_zip64: bool,
}
impl<W: Write + Seek> Writer<W> {
    pub(crate) fn new(out: W, created_at: i64, limit: u64) -> Self {
        Self::with_options(out, created_at, limit, CompressionMode::Deflate, false)
    }

    pub(crate) fn with_options(
        out: W,
        created_at: i64,
        limit: u64,
        mode: CompressionMode,
        force_zip64: bool,
    ) -> Self {
        Self {
            out,
            offset: 0,
            limit: limit.min(MAX_ARCHIVE_BYTES),
            entries: Vec::new(),
            time: dos_time(created_at),
            mode,
            force_zip64,
        }
    }

    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        let next = self
            .offset
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::FileTooLarge, "archive size overflow"))?;
        if next > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "backup archive size limit reached",
            ));
        }
        self.out.write_all(bytes)?;
        self.offset = next;
        Ok(())
    }

    /// Copies exactly `size` uncompressed bytes from `source`; `observe` sees every uncompressed chunk.
    pub(crate) fn entry(
        &mut self,
        name: &str,
        size: u64,
        crc: u32,
        source: &mut dyn Read,
        observe: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        if name.is_empty() || name.len() > MAX_NAME || self.entries.len() >= MAX_ENTRIES {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "entry"));
        }
        if size > MAX_ARCHIVE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "entry too large",
            ));
        }
        let local_offset = self.offset;
        let local_zip64 = self.force_zip64 || size >= ZIP64_RESERVE_THRESHOLD;
        let method = match self.mode {
            CompressionMode::Deflate => METHOD_DEFLATE,
            CompressionMode::Stored => METHOD_STORED,
        };
        let placeholder = build_local_header(name, self.time, method, crc, 0, size, local_zip64);
        self.put(&placeholder)?;
        let data_start = self.offset;
        let mut remaining = size;
        let mut buffer = vec![0u8; CHUNK];
        let mut check = Crc32::new();
        match self.mode {
            CompressionMode::Stored => {
                while remaining > 0 {
                    let want = remaining.min(CHUNK as u64) as usize;
                    source.read_exact(&mut buffer[..want])?;
                    observe(&buffer[..want])?;
                    check.update(&buffer[..want]);
                    self.put(&buffer[..want])?;
                    remaining -= want as u64;
                }
            }
            CompressionMode::Deflate => {
                let sink = LimitedWriter {
                    out: &mut self.out,
                    offset: &mut self.offset,
                    limit: self.limit,
                };
                let mut encoder = DeflateEncoder::new(sink, Compression::default());
                while remaining > 0 {
                    let want = remaining.min(CHUNK as u64) as usize;
                    source.read_exact(&mut buffer[..want])?;
                    observe(&buffer[..want])?;
                    check.update(&buffer[..want]);
                    encoder.write_all(&buffer[..want])?;
                    remaining -= want as u64;
                }
                encoder.finish()?;
            }
        }
        if check.finish() != crc {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "entry changed while archiving",
            ));
        }
        let compressed_size = self.offset - data_start;
        if !local_zip64 && compressed_size >= u64::from(u32::MAX) {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "compressed entry exceeded 32-bit local header",
            ));
        }
        let finalized = build_local_header(
            name,
            self.time,
            method,
            crc,
            compressed_size,
            size,
            local_zip64,
        );
        debug_assert_eq!(finalized.len(), placeholder.len());
        self.out.seek(SeekFrom::Start(local_offset))?;
        self.out.write_all(&finalized)?;
        self.out.seek(SeekFrom::Start(self.offset))?;
        self.entries.push(Written {
            name: name.to_owned(),
            crc,
            method,
            compressed_size,
            uncompressed_size: size,
            offset: local_offset,
            local_zip64,
        });
        Ok(())
    }

    /// Writes the central directory, optional ZIP64 end records, and end record.
    pub(crate) fn finish(mut self) -> io::Result<(W, u64)> {
        let cd_offset = self.offset;
        let mut directory = Vec::new();
        for e in &self.entries {
            let need_uncomp = e.local_zip64 || e.uncompressed_size >= u64::from(u32::MAX);
            let need_comp = e.local_zip64 || e.compressed_size >= u64::from(u32::MAX);
            let need_off = self.force_zip64 || e.offset >= u64::from(u32::MAX);
            let mut extra = Vec::new();
            if need_uncomp || need_comp || need_off {
                let mut payload = Vec::with_capacity(24);
                if need_uncomp {
                    payload.extend_from_slice(&e.uncompressed_size.to_le_bytes());
                }
                if need_comp {
                    payload.extend_from_slice(&e.compressed_size.to_le_bytes());
                }
                if need_off {
                    payload.extend_from_slice(&e.offset.to_le_bytes());
                }
                extra.extend_from_slice(&ZIP64_EXTRA_TAG.to_le_bytes());
                extra.extend_from_slice(&(payload.len() as u16).to_le_bytes());
                extra.extend_from_slice(&payload);
            }
            let needed = if extra.is_empty() {
                NEEDED_DEFLATE
            } else {
                NEEDED_ZIP64
            };
            let made_by = (3u16 << 8) | needed;
            let comp32 = if need_comp {
                u32::MAX
            } else {
                e.compressed_size as u32
            };
            let uncomp32 = if need_uncomp {
                u32::MAX
            } else {
                e.uncompressed_size as u32
            };
            let off32 = if need_off { u32::MAX } else { e.offset as u32 };
            directory.extend_from_slice(&CENTRAL.to_le_bytes());
            directory.extend_from_slice(&made_by.to_le_bytes());
            directory.extend_from_slice(&needed.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes()); // flags
            directory.extend_from_slice(&e.method.to_le_bytes());
            directory.extend_from_slice(&self.time.0.to_le_bytes());
            directory.extend_from_slice(&self.time.1.to_le_bytes());
            directory.extend_from_slice(&e.crc.to_le_bytes());
            directory.extend_from_slice(&comp32.to_le_bytes());
            directory.extend_from_slice(&uncomp32.to_le_bytes());
            directory.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            directory.extend_from_slice(&(extra.len() as u16).to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes()); // comment
            directory.extend_from_slice(&0u16.to_le_bytes()); // disk
            directory.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            directory.extend_from_slice(&(0o100600u32 << 16).to_le_bytes());
            directory.extend_from_slice(&off32.to_le_bytes());
            directory.extend_from_slice(e.name.as_bytes());
            directory.extend_from_slice(&extra);
        }
        let cd_size = directory.len() as u64;
        let count = self.entries.len() as u64;
        let need_zip64_eocd = self.force_zip64
            || cd_offset >= u64::from(u32::MAX)
            || cd_size >= u64::from(u32::MAX)
            || count >= u64::from(u16::MAX);
        self.put(&directory)?;
        if need_zip64_eocd {
            let zip64_eocd_offset = self.offset;
            let mut z64_end = Vec::with_capacity(ZIP64_END_LEN as usize);
            z64_end.extend_from_slice(&ZIP64_END.to_le_bytes());
            z64_end.extend_from_slice(&44u64.to_le_bytes());
            z64_end.extend_from_slice(&((3u16 << 8) | NEEDED_ZIP64).to_le_bytes());
            z64_end.extend_from_slice(&NEEDED_ZIP64.to_le_bytes());
            z64_end.extend_from_slice(&0u32.to_le_bytes()); // disk
            z64_end.extend_from_slice(&0u32.to_le_bytes()); // cd disk
            z64_end.extend_from_slice(&count.to_le_bytes());
            z64_end.extend_from_slice(&count.to_le_bytes());
            z64_end.extend_from_slice(&cd_size.to_le_bytes());
            z64_end.extend_from_slice(&cd_offset.to_le_bytes());
            self.put(&z64_end)?;
            let mut loc = Vec::with_capacity(ZIP64_LOCATOR_LEN as usize);
            loc.extend_from_slice(&ZIP64_LOCATOR.to_le_bytes());
            loc.extend_from_slice(&0u32.to_le_bytes()); // disk
            loc.extend_from_slice(&zip64_eocd_offset.to_le_bytes());
            loc.extend_from_slice(&1u32.to_le_bytes()); // total disks
            self.put(&loc)?;
        }
        let count16 = if need_zip64_eocd && count >= u64::from(u16::MAX) {
            u16::MAX
        } else {
            count as u16
        };
        let cd_size32 = if need_zip64_eocd || cd_size >= u64::from(u32::MAX) {
            u32::MAX
        } else {
            cd_size as u32
        };
        let cd_offset32 = if need_zip64_eocd || cd_offset >= u64::from(u32::MAX) {
            u32::MAX
        } else {
            cd_offset as u32
        };
        let mut end = Vec::with_capacity(END_LEN as usize);
        end.extend_from_slice(&END.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        end.extend_from_slice(&count16.to_le_bytes());
        end.extend_from_slice(&count16.to_le_bytes());
        end.extend_from_slice(&cd_size32.to_le_bytes());
        end.extend_from_slice(&cd_offset32.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        self.put(&end)?;
        self.out.flush()?;
        Ok((self.out, self.offset))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub name: &'static str,
    pub data_offset: u64,
    pub size: u64,
    pub compressed_size: u64,
    pub method: u16,
    pub crc: u32,
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}
fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}
fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes([
        bytes[at],
        bytes[at + 1],
        bytes[at + 2],
        bytes[at + 3],
        bytes[at + 4],
        bytes[at + 5],
        bytes[at + 6],
        bytes[at + 7],
    ])
}

struct DirectoryLoc {
    count: usize,
    directory_at: u64,
    directory_len: u64,
    directory_end: u64,
}

fn locate_directory<R: Read + Seek>(file: &mut R, len: u64) -> Result<DirectoryLoc, ArchiveError> {
    let invalid = ArchiveError::Invalid;
    let eocd_at = len - END_LEN;
    let mut end = [0u8; END_LEN as usize];
    file.seek(SeekFrom::Start(eocd_at))?;
    file.read_exact(&mut end)?;
    if u32_at(&end, 0) != END
        || u16_at(&end, 4) != 0
        || u16_at(&end, 6) != 0
        || u16_at(&end, 8) != u16_at(&end, 10)
        || u16_at(&end, 20) != 0
    {
        return Err(invalid("missing or unsupported end record"));
    }
    let count16 = u16_at(&end, 10);
    let cd_len32 = u32_at(&end, 12);
    let cd_at32 = u32_at(&end, 16);
    if len >= END_LEN + ZIP64_LOCATOR_LEN + ZIP64_END_LEN {
        let loc_at = eocd_at - ZIP64_LOCATOR_LEN;
        let mut loc = [0u8; ZIP64_LOCATOR_LEN as usize];
        file.seek(SeekFrom::Start(loc_at))?;
        file.read_exact(&mut loc)?;
        if u32_at(&loc, 0) == ZIP64_LOCATOR {
            if u32_at(&loc, 4) != 0 || u32_at(&loc, 16) != 1 {
                return Err(invalid("unsupported zip64 locator"));
            }
            let z64_at = u64_at(&loc, 8);
            if z64_at.checked_add(ZIP64_END_LEN) != Some(loc_at) {
                return Err(invalid("misaligned zip64 end record"));
            }
            let mut z64 = [0u8; ZIP64_END_LEN as usize];
            file.seek(SeekFrom::Start(z64_at))?;
            file.read_exact(&mut z64)?;
            if u32_at(&z64, 0) != ZIP64_END
                || u64_at(&z64, 4) != 44
                || u16_at(&z64, 14) > NEEDED_ZIP64
                || u32_at(&z64, 16) != 0
                || u32_at(&z64, 20) != 0
                || u64_at(&z64, 24) != u64_at(&z64, 32)
            {
                return Err(invalid("unsupported zip64 end record"));
            }
            let count64 = u64_at(&z64, 32);
            let cd_len64 = u64_at(&z64, 40);
            let cd_at64 = u64_at(&z64, 48);
            if (count16 != u16::MAX && u64::from(count16) != count64)
                || (cd_len32 != u32::MAX && u64::from(cd_len32) != cd_len64)
                || (cd_at32 != u32::MAX && u64::from(cd_at32) != cd_at64)
            {
                return Err(invalid("zip64 end record disagrees with end record"));
            }
            let count = usize::try_from(count64).map_err(|_| invalid("entry count overflow"))?;
            return Ok(DirectoryLoc {
                count,
                directory_at: cd_at64,
                directory_len: cd_len64,
                directory_end: z64_at,
            });
        }
    }
    if count16 == u16::MAX || cd_len32 == u32::MAX || cd_at32 == u32::MAX {
        return Err(invalid("missing zip64 end record"));
    }
    Ok(DirectoryLoc {
        count: usize::from(count16),
        directory_at: u64::from(cd_at32),
        directory_len: u64::from(cd_len32),
        directory_end: eocd_at,
    })
}

fn parse_central_zip64(
    extra: &[u8],
    uncomp32: u32,
    comp32: u32,
    local32: u32,
) -> Result<(u64, u64, u64), ArchiveError> {
    let invalid = ArchiveError::Invalid;
    let need_uncomp = uncomp32 == u32::MAX;
    let need_comp = comp32 == u32::MAX;
    let need_local = local32 == u32::MAX;
    let expected_payload =
        (usize::from(need_uncomp) + usize::from(need_comp) + usize::from(need_local)) * 8;
    if expected_payload == 0 {
        if !extra.is_empty() {
            return Err(invalid("unexpected directory extra field"));
        }
        return Ok((u64::from(uncomp32), u64::from(comp32), u64::from(local32)));
    }
    if extra.len() != 4 + expected_payload
        || u16_at(extra, 0) != ZIP64_EXTRA_TAG
        || usize::from(u16_at(extra, 2)) != expected_payload
    {
        return Err(invalid("malformed directory zip64 extra field"));
    }
    let mut pos = 4;
    let uncomp = if need_uncomp {
        let v = u64_at(extra, pos);
        pos += 8;
        v
    } else {
        u64::from(uncomp32)
    };
    let comp = if need_comp {
        let v = u64_at(extra, pos);
        pos += 8;
        v
    } else {
        u64::from(comp32)
    };
    let local = if need_local {
        u64_at(extra, pos)
    } else {
        u64::from(local32)
    };
    Ok((uncomp, comp, local))
}

/// Parses and cross-checks the archive structure. Every name must appear exactly once.
pub(crate) fn entries<R: Read + Seek>(
    file: &mut R,
    len: u64,
    names: &[&'static str],
) -> Result<Vec<Entry>, ArchiveError> {
    let invalid = ArchiveError::Invalid;
    if !(END_LEN..=MAX_ARCHIVE_BYTES).contains(&len) {
        return Err(invalid("archive size outside supported range"));
    }
    let loc = locate_directory(file, len)?;
    if loc.count != names.len()
        || loc.directory_len > MAX_CENTRAL_DIR_BYTES
        || loc.directory_at.checked_add(loc.directory_len) != Some(loc.directory_end)
    {
        return Err(invalid("unexpected archive directory"));
    }
    let mut directory = vec![0u8; loc.directory_len as usize];
    file.seek(SeekFrom::Start(loc.directory_at))?;
    file.read_exact(&mut directory)?;
    let mut found: Vec<(Entry, u64)> = Vec::with_capacity(loc.count);
    let mut at = 0usize;
    for _ in 0..loc.count {
        if directory.len() < at + CENTRAL_LEN {
            return Err(invalid("truncated directory record"));
        }
        let r = &directory[at..];
        let method = u16_at(r, 10);
        let name_len = usize::from(u16_at(r, 28));
        let extra_len = usize::from(u16_at(r, 30));
        if u32_at(r, 0) != CENTRAL
            || u16_at(r, 6) > NEEDED_ZIP64
            || u16_at(r, 8) != 0
            || !matches!(method, METHOD_STORED | METHOD_DEFLATE)
            || u16_at(r, 32) != 0
            || u16_at(r, 34) != 0
            || name_len == 0
            || name_len > MAX_NAME
            || extra_len > 28
            || directory.len() < at + CENTRAL_LEN + name_len + extra_len
        {
            return Err(invalid("unsupported directory record"));
        }
        let raw = &r[CENTRAL_LEN..CENTRAL_LEN + name_len];
        let Some(name) = names.iter().copied().find(|n| n.as_bytes() == raw) else {
            return Err(invalid("unexpected archive entry"));
        };
        if found.iter().any(|(e, _)| e.name == name) {
            return Err(invalid("duplicate archive entry"));
        }
        let extra = &r[CENTRAL_LEN + name_len..CENTRAL_LEN + name_len + extra_len];
        let (size, compressed_size, local) =
            parse_central_zip64(extra, u32_at(r, 24), u32_at(r, 20), u32_at(r, 42))?;
        if method == METHOD_STORED && compressed_size != size {
            return Err(invalid("stored entry size mismatch"));
        }
        if size > MAX_ARCHIVE_BYTES || compressed_size > MAX_ARCHIVE_BYTES {
            return Err(invalid("entry size outside supported range"));
        }
        found.push((
            Entry {
                name,
                data_offset: 0,
                size,
                compressed_size,
                method,
                crc: u32_at(r, 16),
            },
            local,
        ));
        at += CENTRAL_LEN + name_len + extra_len;
    }
    if at != directory.len() {
        return Err(invalid("trailing directory bytes"));
    }
    found.sort_by_key(|(_, local)| *local);
    let mut expected = 0u64;
    for (entry, local) in &mut found {
        if *local != expected {
            return Err(invalid("non-contiguous archive layout"));
        }
        let mut fixed = [0u8; LOCAL_LEN as usize];
        file.seek(SeekFrom::Start(*local))?;
        file.read_exact(&mut fixed)?;
        let name_len = entry.name.len();
        let extra_len = usize::from(u16_at(&fixed, 28));
        if u32_at(&fixed, 0) != LOCAL
            || u16_at(&fixed, 4) > NEEDED_ZIP64
            || u16_at(&fixed, 6) != 0
            || u16_at(&fixed, 8) != entry.method
            || u32_at(&fixed, 14) != entry.crc
            || usize::from(u16_at(&fixed, 26)) != name_len
            || !matches!(extra_len, 0 | 20)
        {
            return Err(invalid("local record does not match directory"));
        }
        let mut tail = vec![0u8; name_len + extra_len];
        file.read_exact(&mut tail)?;
        if &tail[..name_len] != entry.name.as_bytes() {
            return Err(invalid("local record does not match directory"));
        }
        let local_comp32 = u32_at(&fixed, 18);
        let local_uncomp32 = u32_at(&fixed, 22);
        let (local_uncomp, local_comp) = if extra_len == usize::from(LOCAL_ZIP64_EXTRA_LEN) {
            let ex = &tail[name_len..];
            if local_comp32 != u32::MAX
                || local_uncomp32 != u32::MAX
                || u16_at(ex, 0) != ZIP64_EXTRA_TAG
                || u16_at(ex, 2) != 16
            {
                return Err(invalid("malformed local zip64 extra field"));
            }
            (u64_at(ex, 4), u64_at(ex, 12))
        } else {
            if local_comp32 == u32::MAX || local_uncomp32 == u32::MAX {
                return Err(invalid("missing local zip64 extra field"));
            }
            (u64::from(local_uncomp32), u64::from(local_comp32))
        };
        if local_uncomp != entry.size || local_comp != entry.compressed_size {
            return Err(invalid("local record does not match directory"));
        }
        entry.data_offset = local
            .checked_add(LOCAL_LEN + name_len as u64 + extra_len as u64)
            .ok_or(invalid("entry offset overflow"))?;
        expected = entry
            .data_offset
            .checked_add(entry.compressed_size)
            .ok_or(invalid("entry overflow"))?;
    }
    if expected != loc.directory_at {
        return Err(invalid("unexpected bytes before directory"));
    }
    Ok(found.into_iter().map(|(e, _)| e).collect())
}

/// Streams one entry's uncompressed bytes to `observe`, enforcing exact byte counts and CRC-32.
pub(crate) fn read_entry<R: Read + Seek>(
    file: &mut R,
    entry: &Entry,
    observe: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> Result<(), ArchiveError> {
    file.seek(SeekFrom::Start(entry.data_offset))?;
    let mut buffer = vec![0u8; CHUNK];
    let mut crc = Crc32::new();
    match entry.method {
        METHOD_STORED => {
            let mut remaining = entry.size;
            while remaining > 0 {
                let want = remaining.min(CHUNK as u64) as usize;
                file.read_exact(&mut buffer[..want])?;
                crc.update(&buffer[..want]);
                observe(&buffer[..want]).map_err(ArchiveError::Io)?;
                remaining -= want as u64;
            }
        }
        METHOD_DEFLATE => {
            let bounded = file.by_ref().take(entry.compressed_size);
            let mut decoder = DeflateDecoder::new(bounded);
            let mut produced = 0u64;
            loop {
                let n = match decoder.read(&mut buffer) {
                    Ok(n) => n,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::InvalidData
                                | io::ErrorKind::InvalidInput
                                | io::ErrorKind::UnexpectedEof
                        ) =>
                    {
                        return Err(ArchiveError::Invalid("corrupt compressed entry"));
                    }
                    Err(e) => return Err(ArchiveError::Io(e)),
                };
                if n == 0 {
                    break;
                }
                produced = produced
                    .checked_add(n as u64)
                    .ok_or(ArchiveError::Invalid("decompressed entry overflow"))?;
                if produced > entry.size {
                    return Err(ArchiveError::Invalid(
                        "decompressed entry exceeds declared size",
                    ));
                }
                crc.update(&buffer[..n]);
                observe(&buffer[..n]).map_err(ArchiveError::Io)?;
            }
            if produced != entry.size {
                return Err(ArchiveError::Invalid("decompressed entry size mismatch"));
            }
            if decoder.total_in() != entry.compressed_size {
                return Err(ArchiveError::Invalid("trailing bytes in compressed entry"));
            }
        }
        _ => return Err(ArchiveError::Invalid("unsupported compression method")),
    }
    if crc.finish() != entry.crc {
        return Err(ArchiveError::Invalid("entry checksum mismatch"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn build_with(entries: &[(&str, &[u8])], mode: CompressionMode, force_zip64: bool) -> Vec<u8> {
        let mut writer = Writer::with_options(
            Cursor::new(Vec::new()),
            1_700_000_000,
            MAX_ARCHIVE_BYTES,
            mode,
            force_zip64,
        );
        for (name, bytes) in entries {
            let mut crc = Crc32::new();
            crc.update(bytes);
            writer
                .entry(
                    name,
                    bytes.len() as u64,
                    crc.finish(),
                    &mut Cursor::new(bytes),
                    &mut |_| Ok(()),
                )
                .unwrap();
        }
        writer.finish().unwrap().0.into_inner()
    }

    fn build(entries: &[(&str, &[u8])]) -> Vec<u8> {
        build_with(entries, CompressionMode::Deflate, false)
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        let mut crc = Crc32::new();
        crc.update(b"123456789");
        assert_eq!(crc.finish(), 0xCBF4_3926);
    }

    #[test]
    fn deflate_stored_and_zip64_archives_round_trip_and_reject_tampering() {
        let names = ["manifest.json", "database.db"];
        let repetitive = vec![b'A'; 64 * 1024];
        for (mode, force_zip64) in [
            (CompressionMode::Stored, false),
            (CompressionMode::Deflate, false),
            (CompressionMode::Deflate, true),
            (CompressionMode::Stored, true),
        ] {
            let bytes = build_with(
                &[("manifest.json", b"{}"), ("database.db", &repetitive)],
                mode,
                force_zip64,
            );
            if mode == CompressionMode::Deflate {
                assert!(
                    bytes.len() < repetitive.len() / 10,
                    "deflate must compress repetitive payloads"
                );
            }
            let found = entries(&mut Cursor::new(&bytes), bytes.len() as u64, &names).unwrap();
            assert_eq!(found.len(), 2);
            let mut out = Vec::new();
            read_entry(&mut Cursor::new(&bytes), &found[1], &mut |c| {
                out.extend_from_slice(c);
                Ok(())
            })
            .unwrap();
            assert_eq!(out, repetitive);
            // A flipped payload byte is caught (either deflate corruption or CRC mismatch).
            let mut flipped = bytes.clone();
            let at = found[1].data_offset as usize;
            flipped[at] ^= 1;
            assert!(matches!(
                read_entry(&mut Cursor::new(&flipped), &found[1], &mut |_| Ok(())),
                Err(ArchiveError::Invalid(_))
            ));
        }

        let bytes = build(&[("manifest.json", b"{}"), ("database.db", b"payload")]);
        // Trailing data, unknown names, missing names and traversal names are refused.
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(entries(&mut Cursor::new(&trailing), trailing.len() as u64, &names).is_err());
        let evil = build(&[("manifest.json", b"{}"), ("../database.db", b"x")]);
        assert!(entries(&mut Cursor::new(&evil), evil.len() as u64, &names).is_err());
        let single = build(&[("manifest.json", b"{}")]);
        assert!(entries(&mut Cursor::new(&single), single.len() as u64, &names).is_err());
        let dup = build(&[("manifest.json", b"{}"), ("manifest.json", b"{}")]);
        assert!(entries(&mut Cursor::new(&dup), dup.len() as u64, &names).is_err());
        assert!(entries(&mut Cursor::new(b"not a zip"), 9, &names).is_err());
    }

    #[test]
    fn writer_enforces_the_size_limit_mid_entry() {
        let mut writer = Writer::with_options(
            Cursor::new(Vec::new()),
            0,
            100,
            CompressionMode::Stored,
            false,
        );
        let payload = vec![7u8; 1000];
        let mut crc = Crc32::new();
        crc.update(&payload);
        let error = writer
            .entry(
                "database.db",
                1000,
                crc.finish(),
                &mut Cursor::new(&payload),
                &mut |_| Ok(()),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
    }

    #[test]
    fn zip64_reader_parses_offsets_and_sizes_beyond_4_gib() {
        // Synthetic virtual archive (>4 GiB) backed only by header regions so the test verifies
        // true 64-bit offsets/sizes without allocating gigabytes of memory or disk.
        struct VirtualArchive {
            len: u64,
            pos: u64,
            regions: Vec<(u64, Vec<u8>)>,
        }
        impl Read for VirtualArchive {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.pos >= self.len {
                    return Ok(0);
                }
                let avail = (self.len - self.pos).min(buf.len() as u64) as usize;
                buf[..avail].fill(0);
                for (start, data) in &self.regions {
                    let end = start + data.len() as u64;
                    let r_start = self.pos.max(*start);
                    let r_end = (self.pos + avail as u64).min(end);
                    if r_start < r_end {
                        let dst_off = (r_start - self.pos) as usize;
                        let src_off = (r_start - *start) as usize;
                        let count = (r_end - r_start) as usize;
                        buf[dst_off..dst_off + count]
                            .copy_from_slice(&data[src_off..src_off + count]);
                    }
                }
                self.pos += avail as u64;
                Ok(avail)
            }
        }
        impl Seek for VirtualArchive {
            fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
                let next = match from {
                    SeekFrom::Start(p) => p as i128,
                    SeekFrom::End(d) => self.len as i128 + d as i128,
                    SeekFrom::Current(d) => self.pos as i128 + d as i128,
                };
                if next < 0 {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "negative seek"));
                }
                self.pos = next as u64;
                Ok(self.pos)
            }
        }

        let big_size: u64 = (u32::MAX as u64) + 1024 * 1024;
        let big_comp: u64 = (u32::MAX as u64) + 512 * 1024;
        let local0 = build_local_header(
            "database.db",
            (0, 0x21),
            METHOD_DEFLATE,
            0x1234_5678,
            big_comp,
            big_size,
            true,
        );
        let local1_off = local0.len() as u64 + big_comp;
        assert!(local1_off > u64::from(u32::MAX));
        let manifest_bytes = b"{}";
        let mut m_crc = Crc32::new();
        m_crc.update(manifest_bytes);
        let local1 = build_local_header(
            "manifest.json",
            (0, 0x21),
            METHOD_STORED,
            m_crc.finish(),
            manifest_bytes.len() as u64,
            manifest_bytes.len() as u64,
            false,
        );
        let cd_offset = local1_off + local1.len() as u64 + manifest_bytes.len() as u64;

        let mut cd = Vec::new();
        // Central entry 0 (database.db, zip64 sizes, offset 0)
        cd.extend_from_slice(&CENTRAL.to_le_bytes());
        cd.extend_from_slice(&((3u16 << 8) | NEEDED_ZIP64).to_le_bytes());
        cd.extend_from_slice(&NEEDED_ZIP64.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&METHOD_DEFLATE.to_le_bytes());
        cd.extend_from_slice(&[0, 0, 0x21, 0]);
        cd.extend_from_slice(&0x1234_5678u32.to_le_bytes());
        cd.extend_from_slice(&u32::MAX.to_le_bytes());
        cd.extend_from_slice(&u32::MAX.to_le_bytes());
        cd.extend_from_slice(&("database.db".len() as u16).to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&[0u8; 10]);
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(b"database.db");
        cd.extend_from_slice(&ZIP64_EXTRA_TAG.to_le_bytes());
        cd.extend_from_slice(&16u16.to_le_bytes());
        cd.extend_from_slice(&big_size.to_le_bytes());
        cd.extend_from_slice(&big_comp.to_le_bytes());

        // Central entry 1 (manifest.json, 32-bit sizes, zip64 offset > 4 GiB)
        cd.extend_from_slice(&CENTRAL.to_le_bytes());
        cd.extend_from_slice(&((3u16 << 8) | NEEDED_ZIP64).to_le_bytes());
        cd.extend_from_slice(&NEEDED_ZIP64.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&METHOD_STORED.to_le_bytes());
        cd.extend_from_slice(&[0, 0, 0x21, 0]);
        cd.extend_from_slice(&m_crc.finish().to_le_bytes());
        cd.extend_from_slice(&(manifest_bytes.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(manifest_bytes.len() as u32).to_le_bytes());
        cd.extend_from_slice(&("manifest.json".len() as u16).to_le_bytes());
        cd.extend_from_slice(&12u16.to_le_bytes());
        cd.extend_from_slice(&[0u8; 10]);
        cd.extend_from_slice(&u32::MAX.to_le_bytes());
        cd.extend_from_slice(b"manifest.json");
        cd.extend_from_slice(&ZIP64_EXTRA_TAG.to_le_bytes());
        cd.extend_from_slice(&8u16.to_le_bytes());
        cd.extend_from_slice(&local1_off.to_le_bytes());

        let cd_size = cd.len() as u64;
        let z64_off = cd_offset + cd_size;
        let mut trailer = cd;
        trailer.extend_from_slice(&ZIP64_END.to_le_bytes());
        trailer.extend_from_slice(&44u64.to_le_bytes());
        trailer.extend_from_slice(&((3u16 << 8) | NEEDED_ZIP64).to_le_bytes());
        trailer.extend_from_slice(&NEEDED_ZIP64.to_le_bytes());
        trailer.extend_from_slice(&0u32.to_le_bytes());
        trailer.extend_from_slice(&0u32.to_le_bytes());
        trailer.extend_from_slice(&2u64.to_le_bytes());
        trailer.extend_from_slice(&2u64.to_le_bytes());
        trailer.extend_from_slice(&cd_size.to_le_bytes());
        trailer.extend_from_slice(&cd_offset.to_le_bytes());
        trailer.extend_from_slice(&ZIP64_LOCATOR.to_le_bytes());
        trailer.extend_from_slice(&0u32.to_le_bytes());
        trailer.extend_from_slice(&z64_off.to_le_bytes());
        trailer.extend_from_slice(&1u32.to_le_bytes());
        trailer.extend_from_slice(&END.to_le_bytes());
        trailer.extend_from_slice(&0u16.to_le_bytes());
        trailer.extend_from_slice(&0u16.to_le_bytes());
        trailer.extend_from_slice(&2u16.to_le_bytes());
        trailer.extend_from_slice(&2u16.to_le_bytes());
        trailer.extend_from_slice(&(cd_size as u32).to_le_bytes());
        trailer.extend_from_slice(&u32::MAX.to_le_bytes());
        trailer.extend_from_slice(&0u16.to_le_bytes());

        let total_len = cd_offset + trailer.len() as u64;
        let mut local1_with_data = local1;
        local1_with_data.extend_from_slice(manifest_bytes);
        let mut v = VirtualArchive {
            len: total_len,
            pos: 0,
            regions: vec![
                (0, local0),
                (local1_off, local1_with_data),
                (cd_offset, trailer),
            ],
        };
        let parsed = entries(&mut v, total_len, &["manifest.json", "database.db"]).unwrap();
        assert_eq!(parsed[0].name, "database.db");
        assert_eq!(parsed[0].size, big_size);
        assert_eq!(parsed[0].compressed_size, big_comp);
        assert_eq!(parsed[1].name, "manifest.json");
        assert_eq!(parsed[1].size, 2);
        let mut out = Vec::new();
        read_entry(&mut v, &parsed[1], &mut |c| {
            out.extend_from_slice(c);
            Ok(())
        })
        .unwrap();
        assert_eq!(out, b"{}");
    }
}
