use super::*;
use std::io::BufReader;

const INVALID: &str = "迁移记录不完整，已保留原数据";
const BUFFER: usize = 32 * 1024;

// JSON 数组没有可靠的长度提示。两端清单同时驻留时，刚越过 2 的幂次会多预留
// 接近一倍的 Entry 空间。大数组按当前长度的 1/8 增长，不信任文件声称的条目数。
pub(super) fn entries<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<Entry>, D::Error> {
    struct Entries;
    impl<'de> serde::de::Visitor<'de> for Entries {
        type Value = Vec<Entry>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("迁移文件清单")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            while let Some(entry) = seq.next_element()? {
                if entries.len() == entries.capacity() && entries.len() >= 256 {
                    entries
                        .try_reserve_exact(entries.len() / 8)
                        .map_err(|_| serde::de::Error::custom("无法为迁移清单分配内存"))?;
                }
                entries.push(entry);
            }
            Ok(entries)
        }
    }
    de.deserialize_seq(Entries)
}

fn open(path: &Path) -> R<File> {
    clean_path(path).map_err(|_| INVALID)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        // 核对期间允许其他读者，不允许写入、删除或替换正在读取的文件。
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|_| INVALID)?;
    let meta = file.metadata().map_err(|_| INVALID)?;
    if !meta.is_file() {
        return Err(INVALID.into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(INVALID.into());
        }
    }
    #[cfg(not(windows))]
    FileExt::try_lock_shared(&file).map_err(|_| INVALID)?;
    Ok(file)
}

struct Input {
    file: File,
    hash: Sha256,
}

impl Read for Input {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.file.read(buf)?;
        self.hash.update(&buf[..n]);
        Ok(n)
    }
}

pub(super) fn read(path: &Path, expected: &str) -> R<Inventory> {
    if expected.len() != 64
        || !expected
            .bytes()
            .all(|n| n.is_ascii_hexdigit() && !n.is_ascii_uppercase())
    {
        return Err(INVALID.into());
    }
    let mut input = Input {
        file: open(path)?,
        hash: Sha256::new(),
    };
    // from_reader 要求到达 EOF。摘要在缓冲层下按块计算，包含 JSON 尾部空白；
    // 全程只打开一次，核对通过前不向调用方暴露任何清单条目。
    let items = serde_json::from_reader(BufReader::with_capacity(BUFFER, &mut input))
        .map_err(|_| INVALID)?;
    if hex::encode(input.hash.finalize()) != expected {
        return Err(INVALID.into());
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    #[test]
    fn inventory_growth_is_bounded_and_preserves_order_across_capacity_boundaries() {
        let mut inventory = Inventory::default();
        for n in 0..2049 {
            inventory.source.push(Entry::new(
                Item {
                    kind: 1,
                    name: PathBuf::from(format!("archive/{n}")).into_boxed_path(),
                    size: n,
                    modified: 0,
                },
                n.to_string(),
                [n as u8; 32],
            ));
        }
        let bytes = serde_json::to_vec(&inventory).unwrap();
        let loaded: Inventory = serde_json::from_slice(&bytes).unwrap();
        assert!(loaded.source.capacity() <= 2049 + 2049 / 8);
        assert_eq!(serde_json::to_vec(&loaded).unwrap(), bytes);
    }

    #[test]
    fn authenticates_trailing_whitespace_across_buffers_and_requires_eof() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manifest.json");
        let mut data = serde_json::to_vec(&Inventory::default()).unwrap();
        let original = hash(&data);
        data.resize(BUFFER * 3 + 1, b' ');
        let padded = hash(&data);
        fs::write(&path, &data).unwrap();
        assert!(read(&path, &padded).unwrap().source.is_empty());
        assert_eq!(read(&path, &original).err().as_deref(), Some(INVALID));
        *data.last_mut().unwrap() = b'\n';
        fs::write(&path, &data).unwrap();
        assert_eq!(read(&path, &padded).err().as_deref(), Some(INVALID));
        data.extend_from_slice(b"{}");
        fs::write(&path, &data).unwrap();
        assert_eq!(read(&path, &hash(&data)).err().as_deref(), Some(INVALID));
    }

    #[test]
    fn replacement_cannot_supply_a_different_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manifest.json");
        let old = dir.path().join("old.json");
        let data = serde_json::to_vec(&Inventory::default()).unwrap();
        fs::write(&path, &data).unwrap();
        let pinned = open(&path).unwrap();
        #[cfg(windows)]
        {
            assert!(fs::rename(&path, &old).is_err());
            assert!(OpenOptions::new().write(true).open(&path).is_err());
        }
        drop(pinned);
        fs::rename(&path, &old).unwrap();
        fs::write(&path, b"{\"destination\":[],\"source\":[]}").unwrap();
        assert_eq!(read(&path, &hash(&data)).err().as_deref(), Some(INVALID));
    }

    #[cfg(windows)]
    #[test]
    fn active_writer_blocks_manifest_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manifest.json");
        let data = serde_json::to_vec(&Inventory::default()).unwrap();
        fs::write(&path, &data).unwrap();
        let writer = OpenOptions::new().write(true).open(&path).unwrap();
        assert_eq!(read(&path, &hash(&data)).err().as_deref(), Some(INVALID));
        drop(writer);
        assert!(read(&path, &hash(&data)).is_ok());
    }
}
