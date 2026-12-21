use crate::{FileDeclShape, mmap_pack::StubPack};
use jux_base::{Digest, SpecChannel};
use rkyv::util::AlignedVec;
use std::{
    fs,
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
};
const HEADER: usize = 128;
const MAGIC: &[u8; 8] = b"JUXSTUB\0";
// Recovery of malformed parameter lists changed the body ordinals.
const SCHEMA: &[u8; 8] = b"JUXS0002";
const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;

/// Content-addressed, validated persistent declaration cache.
#[derive(Debug, Clone)]
pub struct StubStore {
    root: PathBuf,
}
impl StubStore {
    /// Creates a store rooted at `root`.
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    fn path(&self, content: Digest, channel: &SpecChannel) -> PathBuf {
        let channel = Digest::hash(channel.cache_namespace().as_bytes());
        self.root.join(channel.to_hex()).join(content.to_hex())
    }
    /// Publishes all module shapes under the digest of the ordered source list.
    ///
    /// # Errors
    /// Returns an I/O error if serialization or publication fails.
    pub fn save_pack(
        &self,
        channel: &SpecChannel,
        entries: &[(Digest, &FileDeclShape)],
    ) -> io::Result<Digest> {
        let key = crate::pack_key(
            &entries
                .iter()
                .map(|(digest, _)| *digest)
                .collect::<Vec<_>>(),
        );
        let path = self.path(key, channel).with_extension("pack");
        crate::mmap_pack::save(&path, key, channel, entries, false)?;
        Ok(key)
    }
    /// Publishes a module pack only when its encoded size reaches 64 KiB.
    ///
    /// # Errors
    /// Returns an I/O error when serialization or publication fails.
    pub fn save_pack_if_large(
        &self,
        channel: &SpecChannel,
        entries: &[(Digest, &FileDeclShape)],
    ) -> io::Result<Option<Digest>> {
        let key = crate::pack_key(
            &entries
                .iter()
                .map(|(digest, _)| *digest)
                .collect::<Vec<_>>(),
        );
        let path = self.path(key, channel).with_extension("pack");
        Ok(crate::mmap_pack::save(&path, key, channel, entries, true)?.then_some(key))
    }
    /// Opens a validated module pack; corrupt packs are discarded.
    pub fn load_pack(&self, key: Digest, channel: &SpecChannel) -> Option<StubPack> {
        let _span = jux_base::trace::span("stub", "load_stub_pack");
        let path = self.path(key, channel).with_extension("pack");
        let pack = match StubPack::open(&path) {
            Ok(pack) => pack,
            Err(error)
                if error.kind() == io::ErrorKind::InvalidData
                    || error.kind() == io::ErrorKind::UnexpectedEof =>
            {
                let _ = fs::remove_file(path);
                return None;
            }
            Err(_) => return None,
        };
        if pack.valid(key, channel) {
            Some(pack)
        } else {
            drop(pack);
            let _ = fs::remove_file(path);
            None
        }
    }
    /// Returns whether a cached shape entry exists on disk for `content`.
    pub fn contains(&self, content: Digest, channel: &SpecChannel) -> bool {
        self.path(content, channel).is_file()
    }
    /// Loads a cached shape, discarding corrupted or incompatible entries.
    pub fn load(&self, content: Digest, channel: &SpecChannel) -> Option<FileDeclShape> {
        let path = self.path(content, channel);
        let result = Self::read(&path, content, channel);
        if result.is_none() && path.exists() {
            let _ = fs::remove_file(path);
        }
        result
    }
    fn read(path: &Path, content: Digest, channel: &SpecChannel) -> Option<FileDeclShape> {
        let mut file = fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        if len > MAX_ENTRY_BYTES {
            return None;
        }
        let len = usize::try_from(len).ok()?;
        let mut aligned = AlignedVec::<16>::with_capacity(len);
        aligned.resize(len, 0);
        file.read_exact(&mut aligned).ok()?;
        decode(&aligned, content, channel)
    }
    /// Atomically publishes a validated content-addressed entry.
    ///
    /// # Errors
    /// Returns an I/O error if serialization or publication fails.
    pub fn save(
        &self,
        content: Digest,
        channel: &SpecChannel,
        shape: &FileDeclShape,
    ) -> io::Result<()> {
        let payload = rkyv::to_bytes::<rkyv::rancor::Error>(shape)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let path = self.path(content, channel);
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("cache path has no parent"))?;
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        let mut header = [0u8; HEADER];
        header[..8].copy_from_slice(MAGIC);
        header[8..10].copy_from_slice(&1u16.to_le_bytes());
        header[10] = if cfg!(target_endian = "little") { 1 } else { 2 };
        header[11..19].copy_from_slice(SCHEMA);
        header[19..51]
            .copy_from_slice(Digest::hash(channel.cache_namespace().as_bytes()).as_bytes());
        header[51..83].copy_from_slice(content.as_bytes());
        header[83..115].copy_from_slice(Digest::hash(&payload).as_bytes());
        {
            let mut writer = BufWriter::new(&mut temp);
            writer.write_all(&header)?;
            writer.write_all(&payload)?;
            writer.flush()?;
        }
        temp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}
fn decode(bytes: &[u8], content: Digest, channel: &SpecChannel) -> Option<FileDeclShape> {
    let h = bytes.get(..HEADER)?;
    let payload = bytes.get(HEADER..)?;
    if &h[..8] != MAGIC
        || h[8..10] != 1u16.to_le_bytes()
        || h[10] != if cfg!(target_endian = "little") { 1 } else { 2 }
        || &h[11..19] != SCHEMA
        || &h[19..51] != Digest::hash(channel.cache_namespace().as_bytes()).as_bytes()
        || &h[51..83] != content.as_bytes()
        || &h[83..115] != Digest::hash(payload).as_bytes()
    {
        return None;
    }
    let archived =
        rkyv::access::<crate::ArchivedFileDeclShape, rkyv::rancor::Error>(payload).ok()?;
    rkyv::deserialize::<FileDeclShape, rkyv::rancor::Error>(archived).ok()
}
