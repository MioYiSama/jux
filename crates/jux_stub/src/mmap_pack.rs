use crate::{ArchivedFileDeclShape, FileDeclShape};
use jux_base::{Digest, DigestHasher, SpecChannel};
use memmap2::{Mmap, MmapOptions};
use rkyv::util::AlignedVec;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};

const HEADER: usize = 128;
const RECORD: usize = 48;
const MAGIC: &[u8; 8] = b"JUXPACK\0";

/// Digest of a module's ordered source contents, suitable as a pack key.
pub fn pack_key(contents: &[Digest]) -> Digest {
    let mut h = DigestHasher::new_domain("jux stub pack v1");
    h.update_u64(u64::try_from(contents.len()).unwrap_or(u64::MAX));
    for digest in contents {
        h.update_digest(*digest);
    }
    h.finalize()
}
/// Read-only, immutable snapshot of a published module stub pack.
#[derive(Debug)]
pub struct StubPack {
    mmap: Mmap,
}
impl StubPack {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let len = usize::try_from(file.metadata()?.len())
            .map_err(|_| io::Error::other("pack is too large"))?;
        if len == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "empty pack"));
        }
        // An anonymous snapshot stays valid even if another process truncates the cache file.
        let mut data = MmapOptions::new().len(len).map_anon()?;
        file.read_exact(&mut data)?;
        Ok(Self {
            mmap: data.make_read_only()?,
        })
    }
    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.mmap
    }
    fn payload(&self, record: &[u8]) -> Option<&[u8]> {
        let offset =
            usize::try_from(u64::from_le_bytes(record.get(32..40)?.try_into().ok()?)).ok()?;
        let len = usize::try_from(u64::from_le_bytes(record.get(40..48)?.try_into().ok()?)).ok()?;
        if offset % 16 != 0 {
            return None;
        }
        self.mmap.get(offset..offset.checked_add(len)?)
    }
    fn records(&self) -> Option<impl ExactSizeIterator<Item = &[u8]>> {
        let count = u32::from_le_bytes(self.mmap.get(115..119)?.try_into().ok()?) as usize;
        let end = HEADER.checked_add(count.checked_mul(RECORD)?)?;
        Some(
            self.mmap
                .get(HEADER..end)?
                .as_chunks::<RECORD>()
                .0
                .iter()
                .map(<[u8; RECORD]>::as_slice),
        )
    }
    pub(crate) fn valid(&self, key: Digest, channel: &SpecChannel) -> bool {
        let Some(h) = self.mmap.get(..HEADER) else {
            return false;
        };
        if &h[..8] != MAGIC
            || h[8..10] != 1u16.to_le_bytes()
            || h[10] != if cfg!(target_endian = "little") { 1 } else { 2 }
            || &h[11..19] != b"JUXP0002"
            || &h[19..51] != Digest::hash(channel.cache_namespace().as_bytes()).as_bytes()
            || &h[51..83] != key.as_bytes()
            || &h[83..115] != Digest::hash(&self.mmap[HEADER..]).as_bytes()
        {
            return false;
        }
        self.records().is_some_and(|mut records| {
            records.all(|record| {
                self.payload(record).is_some_and(|payload| {
                    rkyv::access::<ArchivedFileDeclShape, rkyv::rancor::Error>(payload).is_ok()
                })
            })
        })
    }
    /// Returns the declaration shape for a source digest in this pack.
    pub fn get(&self, content: Digest) -> Option<FileDeclShape> {
        let records = self.records()?;
        let count = records.len();
        let mut lo = 0;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let at = HEADER + mid * RECORD;
            if &self.mmap[at..at + 32] < content.as_bytes().as_slice() {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == count {
            return None;
        }
        let at = HEADER + lo * RECORD;
        let record = &self.mmap[at..at + RECORD];
        if &record[..32] != content.as_bytes() {
            return None;
        }
        let archived =
            rkyv::access::<ArchivedFileDeclShape, rkyv::rancor::Error>(self.payload(record)?)
                .ok()?;
        rkyv::deserialize::<FileDeclShape, rkyv::rancor::Error>(archived).ok()
    }
}
pub(crate) fn save(
    path: &Path,
    key: Digest,
    channel: &SpecChannel,
    entries: &[(Digest, &FileDeclShape)],
    only_large: bool,
) -> io::Result<bool> {
    let count =
        u32::try_from(entries.len()).map_err(|_| io::Error::other("too many pack entries"))?;
    let table_len = entries
        .len()
        .checked_mul(RECORD)
        .and_then(|n| n.checked_add(HEADER))
        .ok_or_else(|| io::Error::other("pack table too large"))?;
    let mut data = AlignedVec::<16>::new();
    data.resize(table_len, 0);
    let mut order: Vec<_> = entries.iter().collect();
    order.sort_by_key(|(digest, _)| *digest);
    for (i, (digest, shape)) in order.into_iter().enumerate() {
        let padding = (16 - data.len() % 16) % 16;
        data.resize(data.len() + padding, 0);
        let offset = data.len();
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(*shape)
            .map_err(|e| io::Error::other(e.to_string()))?;
        data.extend_from_slice(&bytes);
        let record = HEADER + i * RECORD;
        data[record..record + 32].copy_from_slice(digest.as_bytes());
        data[record + 32..record + 40].copy_from_slice(
            &u64::try_from(offset)
                .map_err(|_| io::Error::other("pack offset overflow"))?
                .to_le_bytes(),
        );
        data[record + 40..record + 48].copy_from_slice(
            &u64::try_from(bytes.len())
                .map_err(|_| io::Error::other("pack length overflow"))?
                .to_le_bytes(),
        );
    }
    if only_large && data.len() < 64 * 1024 {
        return Ok(false);
    }
    let payload_hash = Digest::hash(&data[HEADER..]);
    data[..8].copy_from_slice(MAGIC);
    data[8..10].copy_from_slice(&1u16.to_le_bytes());
    data[10] = if cfg!(target_endian = "little") { 1 } else { 2 };
    data[11..19].copy_from_slice(b"JUXP0002");
    data[19..51].copy_from_slice(Digest::hash(channel.cache_namespace().as_bytes()).as_bytes());
    data[51..83].copy_from_slice(key.as_bytes());
    data[83..115].copy_from_slice(payload_hash.as_bytes());
    data[115..119].copy_from_slice(&count.to_le_bytes());
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("pack path has no parent"))?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&data)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(true)
}
