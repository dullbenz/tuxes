use crate::scanner::{hash_file, map_files};
use crate::{HashError, NodeHash, ScanOptions};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const CACHE_VERSION: &str = "file-hashes-v1";

pub(crate) struct FileCache {
    path: PathBuf,
    entries: BTreeMap<String, Entry>,
    dirty: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    size: u64,
    modified: i128,
    changed: i128,
    identity: [u64; 3],
    executable: bool,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    stamp: Stamp,
    digest: NodeHash,
}

pub(crate) struct ScannedFile {
    pub(crate) path: PathBuf,
    pub(crate) digest: NodeHash,
    entry: Option<Entry>,
}

impl FileCache {
    pub(crate) fn load(root: &Path, directory: &Path, options: &ScanOptions) -> Option<Self> {
        if options.follow_symlinks {
            return None;
        }
        let directory = cache_directory(directory).ok()?;
        // A scan must never include its own index or any temporary writes.
        if directory.starts_with(root) || root.starts_with(&directory) {
            return None;
        }
        let mut key = blake3::Hasher::new();
        key.update(&options.max_file_size.to_le_bytes());
        key.update(root.as_os_str().as_encoded_bytes());
        let path = directory.join(format!("{CACHE_VERSION}-{}.json", key.finalize().to_hex()));
        let entries = File::open(&path)
            .ok()
            .and_then(|file| serde_json::from_reader(BufReader::new(file)).ok())
            .unwrap_or_default();
        Some(Self {
            path,
            entries,
            dirty: false,
        })
    }

    pub(crate) fn scan(
        &self,
        root: &Path,
        paths: Vec<PathBuf>,
        options: &ScanOptions,
        reuse: bool,
    ) -> Result<Vec<ScannedFile>, HashError> {
        let cutoff = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            // Leave room for filesystems that report only whole seconds.
            .map(|now| now.as_nanos() as i128 - 2_000_000_000);
        map_files(root, paths, options, |path| {
            let absolute = root.join(&path);
            let result = self.inspect(&path, &absolute, options, reuse, cutoff);
            result.map_err(|error| HashError::io(absolute.display().to_string(), error))
        })
    }

    fn inspect(
        &self,
        path: &Path,
        absolute: &Path,
        options: &ScanOptions,
        reuse: bool,
        cutoff: Option<i128>,
    ) -> io::Result<ScannedFile> {
        let (metadata, stamp, file) = inspect(absolute)?;
        let stamp = stamp.filter(|stamp| {
            path.to_str().is_some()
                && metadata.len() <= options.max_file_size
                && cutoff.is_some_and(|cutoff| stamp.modified < cutoff && stamp.changed < cutoff)
        });
        let cached = if reuse {
            path.to_str().and_then(|name| self.entries.get(name))
        } else {
            None
        };
        let digest = match cached {
            Some(entry) if stamp.as_ref() == Some(&entry.stamp) => entry.digest,
            _ => hash_file(absolute, &metadata, options.max_file_size, file)?,
        };
        let entry = if let Some(stamp) = stamp {
            // A writer may have changed or replaced the file during the scan.
            let unchanged = cached.is_some_and(|entry| entry.stamp == stamp)
                || inspect(absolute)
                    .ok()
                    .and_then(|(_, current, _)| current)
                    .is_some_and(|current| current == stamp);
            unchanged.then_some(Entry { stamp, digest })
        } else {
            None
        };
        Ok(ScannedFile {
            path: path.to_owned(),
            digest,
            entry,
        })
    }

    pub(crate) fn replace(&mut self, files: &mut [ScannedFile]) {
        let entries = files
            .iter_mut()
            .filter_map(|file| Some((file.path.to_str()?.to_owned(), file.entry.take()?)))
            .collect();
        if entries != self.entries {
            self.entries = entries;
            self.dirty = true;
        }
    }

    pub(crate) fn update(&mut self, files: &mut [ScannedFile], removed: &[PathBuf]) {
        for path in removed {
            if let Some(name) = path.to_str() {
                self.dirty |= self.entries.remove(name).is_some();
            }
        }
        for file in files {
            let Some(name) = file.path.to_str() else {
                continue;
            };
            match file.entry.take() {
                Some(entry) if self.entries.get(name) != Some(&entry) => {
                    self.entries.insert(name.to_owned(), entry);
                    self.dirty = true;
                }
                None => self.dirty |= self.entries.remove(name).is_some(),
                Some(_) => {}
            }
        }
    }

    pub(crate) fn save(&mut self) -> io::Result<()> {
        if self.dirty {
            let directory = self.path.parent().expect("cache file has a parent");
            let mut file = tempfile::NamedTempFile::new_in(directory)?;
            {
                let mut writer = BufWriter::new(file.as_file_mut());
                serde_json::to_writer(&mut writer, &self.entries)?;
                writer.flush()?;
            }
            file.persist(&self.path)?;
            self.dirty = false;
        }
        Ok(())
    }
}

fn cache_directory(directory: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(directory)?;
    directory.canonicalize()
}

#[cfg(unix)]
fn inspect(path: &Path) -> io::Result<(fs::Metadata, Option<Stamp>, Option<File>)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path)?;
    let timestamp =
        |seconds: i64, nanos: i64| i128::from(seconds) * 1_000_000_000 + i128::from(nanos);
    let stamp = Stamp {
        size: metadata.len(),
        modified: timestamp(metadata.mtime(), metadata.mtime_nsec()),
        changed: timestamp(metadata.ctime(), metadata.ctime_nsec()),
        identity: [metadata.dev(), metadata.ino(), 0],
        executable: crate::scanner::executable(&metadata),
    };
    Ok((metadata, Some(stamp), None))
}

#[cfg(windows)]
fn inspect(path: &Path) -> io::Result<(fs::Metadata, Option<Stamp>, Option<File>)> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    let stamp = windows_stamp(&file, &metadata);
    Ok((metadata, stamp, Some(file)))
}

#[cfg(windows)]
fn windows_stamp(file: &File, metadata: &fs::Metadata) -> Option<Stamp> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FILE_ID_INFO, FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut basic = FILE_BASIC_INFO::default();
    let mut id = FILE_ID_INFO::default();
    // The handle is valid while borrowed and each buffer has the size and
    // layout required by its corresponding information class.
    let supported = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            std::ptr::from_mut(&mut basic).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        ) != 0
            && GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                std::ptr::from_mut(&mut id).cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            ) != 0
    };
    if !supported
        || basic.ChangeTime <= 0
        || basic.LastWriteTime <= 0
        || id.FileId.Identifier == [0; 16]
    {
        return None;
    }
    let (a, b) = id.FileId.Identifier.split_at(8);
    let a = u64::from_le_bytes(a.try_into().ok()?);
    let b = u64::from_le_bytes(b.try_into().ok()?);
    // FILETIME counts 100 ns ticks from 1601.
    let timestamp = |ticks: i64| (i128::from(ticks) - 116_444_736_000_000_000) * 100;
    Some(Stamp {
        size: metadata.len(),
        modified: timestamp(basic.LastWriteTime),
        changed: timestamp(basic.ChangeTime),
        identity: [id.VolumeSerialNumber, a, b],
        executable: false,
    })
}

#[cfg(not(any(unix, windows)))]
fn inspect(path: &Path) -> io::Result<(fs::Metadata, Option<Stamp>, Option<File>)> {
    Ok((fs::metadata(path)?, None, None))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::IncrementalScanner;
    use std::fs::FileTimes;

    #[test]
    fn restart_reuses_hashes_and_invalidates_a_preserved_mtime() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        let directory = tmp.path().join("cache");
        fs::create_dir(&root).unwrap();
        let file = root.join("example");
        fs::write(&file, b"old").unwrap();
        let initial = fs::metadata(&file).unwrap().modified().unwrap();

        // Let the initial write fall outside the timestamp safety window.
        std::thread::sleep(std::time::Duration::from_millis(2100));
        let options = ScanOptions::default();
        let mut first =
            IncrementalScanner::new_with_cache(&root, options.clone(), &directory).unwrap();
        first.save_cache().unwrap();
        let root = first.tree().root_path().to_owned();
        let cache = FileCache::load(&root, &directory, &options).unwrap();
        let entry = cache.entries.get("example").expect("file hash saved");

        let resumed =
            IncrementalScanner::new_with_cache(&root, options.clone(), &directory).unwrap();
        assert_eq!(resumed.tree().root_hash(), first.tree().root_hash());
        let previous = entry.digest;

        fs::write(&file, b"new").unwrap();
        File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_times(FileTimes::new().set_modified(initial))
            .unwrap();
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), initial);

        let checked = cache
            .inspect(Path::new("example"), &file, &options, true, Some(i128::MAX))
            .unwrap();
        assert_ne!(checked.digest, previous);
        let resumed =
            IncrementalScanner::new_with_cache(&root, options.clone(), &directory).unwrap();
        let fresh = IncrementalScanner::new(&root, options).unwrap();
        assert_eq!(resumed.tree().root_hash(), fresh.tree().root_hash());
        assert_ne!(resumed.tree().root_hash(), first.tree().root_hash());
    }

    #[test]
    fn cache_hits_return_the_stored_digest_and_explicit_reads_bypass_it() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("file");
        fs::write(&project, b"content").unwrap();
        let (_, stamp, _) = inspect(&project).unwrap();
        let stamp = stamp.expect("Unix file metadata");
        let options = ScanOptions::default();
        let marker = NodeHash::of_content(b"cache hit marker");
        let cache = FileCache {
            path: tmp.path().join("cache"),
            entries: BTreeMap::from([(
                "file".into(),
                Entry {
                    stamp,
                    digest: marker,
                },
            )]),
            dirty: false,
        };
        let file = Path::new("file");
        let reused = cache
            .inspect(file, &project, &options, true, Some(i128::MAX))
            .unwrap();
        let read = cache
            .inspect(file, &project, &options, false, Some(i128::MAX))
            .unwrap();
        assert_eq!(reused.digest, marker);
        assert_ne!(read.digest, marker);
    }
}
