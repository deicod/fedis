//! Blocking private object store. Run on a bounded blocking worker.
//! The operator supplies a dedicated, service-owned directory outside the web root.
use rustix::fs::{self, AtFlags, Mode, OFlags};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

pub(crate) const DESCRIPTION_LIMIT: usize = 1500;
pub(crate) const UPLOAD_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy)]
pub enum Storage {
    Staging,
    Durable,
    Cache,
}

#[derive(Default, Debug, PartialEq)]
pub struct Usage {
    pub staging: u64,
    pub durable: u64,
    pub cache: u64,
}

pub struct Object {
    pub key: Key,
    pub bytes: u64,
}

pub struct Key(String);

impl Key {
    fn new(storage: Storage) -> io::Result<Self> {
        let prefix = match storage {
            Storage::Staging => 's',
            Storage::Durable => 'd',
            Storage::Cache => 'c',
        };
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|_| io::Error::other("key generation failed"))?;
        Ok(Self(format!("{prefix}{}", hex::encode(random))))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn parse(value: &str) -> Option<Self> {
        let [b's' | b'd' | b'c', rest @ ..] = value.as_bytes() else {
            return None;
        };
        (rest.len() == 64 && rest.iter().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')))
            .then(|| Self(value.into()))
    }
}

mod s3;
pub struct Store(Backend);
enum Backend {
    Local(File),
    Bucket(s3::Bucket),
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) enum Cursor {
    Local(fs::Dir),
    Bucket(String),
}

impl Store {
    pub fn open(root: &Path) -> io::Result<Self> {
        let dir = File::from(fs::open(
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let meta = dir.metadata()?;
        if meta.mode() & 0o077 != 0 || meta.uid() != rustix::process::geteuid().as_raw() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self(Backend::Local(dir)))
    }

    /// The caller reserves a byte budget before transfer. Return only after
    /// syncing the local file and directory or receiving PUT success.
    pub fn write(&self, storage: Storage, input: impl Read, budget: u64) -> io::Result<Object> {
        self.create(Key::new(storage)?, input, budget)
    }

    fn create(&self, key: Key, mut input: impl Read, budget: u64) -> io::Result<Object> {
        let dir = match &self.0 {
            Backend::Local(dir) => dir,
            Backend::Bucket(bucket) => return bucket.create(key, input, budget),
        };
        let mut file = File::from(fs::openat(
            dir,
            key.as_str(),
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        let result = (|| {
            let mut buffer = [0; 16 * 1024];
            let mut bytes = 0;
            loop {
                let n = match input.read(&mut buffer) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    other => other?,
                };
                if n == 0 {
                    break;
                }
                if n as u64 > budget - bytes {
                    return Err(io::ErrorKind::StorageFull.into());
                }
                file.write_all(&buffer[..n])?;
                bytes += n as u64;
            }
            if bytes == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            file.sync_all()?;
            dir.sync_all()?;
            Ok(bytes)
        })();
        match result {
            Ok(bytes) => Ok(Object { key, bytes }),
            Err(error) => {
                drop(file);
                self.delete(&key)?;
                Err(error)
            }
        }
    }

    pub fn read(&self, key: &Key, offset: u64, length: u64) -> io::Result<io::Take<File>> {
        let dir = match &self.0 {
            Backend::Local(dir) => dir,
            Backend::Bucket(bucket) => return bucket.read(key, offset, length),
        };
        let mut file = File::from(fs::openat(
            dir,
            key.as_str(),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?);
        let meta = file.metadata()?;
        if !meta.is_file() || offset > meta.len() || length > meta.len() - offset {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        file.seek(SeekFrom::Start(offset))?;
        Ok(file.take(length))
    }

    pub fn delete(&self, key: &Key) -> io::Result<()> {
        let dir = match &self.0 {
            Backend::Local(dir) => dir,
            Backend::Bucket(bucket) => return bucket.delete(key),
        };
        match fs::unlinkat(dir, key.as_str(), AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => dir.sync_all(),
            Err(e) => Err(e.into()),
        }
    }

    /// Reconcile logical bytes, including orphaned attempts. A scan during
    /// transfers is approximate and cannot reserve quota.
    pub fn usage(&self) -> io::Result<Usage> {
        let dir = match &self.0 {
            Backend::Local(dir) => dir,
            Backend::Bucket(bucket) => return bucket.usage(),
        };
        let mut usage = Usage::default();
        for entry in fs::Dir::read_from(dir)? {
            let entry = entry?;
            let Some(key) = entry.file_name().to_str().ok().and_then(Key::parse) else {
                continue;
            };
            let stat = match fs::statat(dir, key.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Err(rustix::io::Errno::NOENT) => continue,
                other => other?,
            };
            if fs::FileType::from_raw_mode(stat.st_mode) != fs::FileType::RegularFile {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let total = match key.as_str().as_bytes()[0] {
                b's' => &mut usage.staging,
                b'd' => &mut usage.durable,
                _ => &mut usage.cache,
            };
            *total = total
                .checked_add(stat.st_size as u64)
                .ok_or(io::ErrorKind::InvalidData)?;
        }
        Ok(usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn private_immutable_objects() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o755))?;
        assert!(Store::open(root).is_err());
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))?;
        let store = Store::open(root)?;
        let (original, retry) = contract(&store, &Store::open(root)?)?;
        let path = root.join(original.key.as_str());
        assert_eq!(path.metadata()?.mode() & 0o777, 0o600);
        store.delete(&original.key)?;
        symlink(root.join(retry.key.as_str()), path)?;
        assert!(store.read(&original.key, 0, 1).is_err());
        Ok(())
    }

    fn contract(store: &Store, reader: &Store) -> io::Result<(Object, Object)> {
        let original = store.write(Storage::Staging, &b"private"[..], 7)?;
        assert_eq!(original.bytes, 7);
        let collision = Key::parse(original.key.as_str()).unwrap();
        assert_eq!(
            store
                .create(collision, &b"changed"[..], 7)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        let retry = store.write(Storage::Staging, &b"retry"[..], 7)?;
        assert_ne!(original.key.as_str(), retry.key.as_str());
        let mut bytes = vec![];
        std::thread::scope(|scope| {
            scope
                .spawn(|| reader.read(&original.key, 1, 3)?.read_to_end(&mut bytes))
                .join()
                .unwrap()
        })?;
        assert_eq!(bytes, b"riv");
        assert!(store.read(&original.key, 1, u64::MAX).is_err());
        let full = store.write(Storage::Durable, &b"f\0ll"[..], 4)?;
        let mut data = [0; 4];
        reader.read(&full.key, 0, 4)?.read_exact(&mut data)?;
        assert_eq!(&data, b"f\0ll");
        let remote = store.write(Storage::Cache, &b"remote"[..], 6)?;
        assert_eq!(
            store.usage()?,
            Usage {
                staging: 12,
                durable: 4,
                cache: 6
            }
        );
        assert!(reader.read(&original.key, 7, 0).is_ok());
        assert!(reader.read(&original.key, 8, 0).is_err());
        assert!(reader.read(&original.key, 7, 1).is_err());
        assert!(reader.read(&original.key, 6, 2).is_err());
        reader.delete(&full.key)?;
        reader.delete(&full.key)?;
        assert!(store.read(&full.key, 0, 1).is_err());
        reader.delete(&remote.key)?;
        assert_eq!(store.usage()?.durable, 0);
        assert!(Key::parse("../raw").is_none());
        Ok((original, retry))
    }

    #[test]
    #[ignore = "requires disposable empty MinIO bucket"]
    fn shared_bucket() -> io::Result<()> {
        let endpoint = std::env::var("FEDIS_TEST_ENDPOINT").unwrap();
        let mut config = tempfile::NamedTempFile::new()?;
        serde_json::to_writer(
            &mut config,
            &serde_json::json!({
                "endpoint":endpoint,"bucket":"fedis-test","region":"us-east-1",
                "access_key":std::env::var("MINIO_ROOT_USER").unwrap(),
                "secret_key":std::env::var("MINIO_ROOT_PASSWORD").unwrap()
            }),
        )?;
        let writer = Store::s3(config.path())?;
        let reader = Store::s3(config.path())?;
        failures(&writer)?;
        let (original, retry) = contract(&writer, &reader)?;
        let mut anon = curl::easy::Easy::new();
        anon.url(&format!("{endpoint}/fedis-test/{}", original.key.as_str()))?;
        anon.proxy("")?;
        anon.write_function(|data| Ok(data.len()))?;
        anon.perform()?;
        assert_eq!(anon.response_code()?, 403);
        for _ in 0..63 {
            writer.write(Storage::Cache, &b"x"[..], 1)?;
        }
        assert_eq!(reader.usage()?.cache, 63);
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            let (cursor, keys) = reader.scan(None)?;
            assert!(keys.is_empty() && cursor.is_some());
            assert!(reader.scan(cursor)?.0.is_none());
        }
        reader.delete(&original.key)?;
        reader.delete(&retry.key)?;
        Ok(())
    }

    #[test]
    fn partial_writes_rolled_back() -> io::Result<()> {
        let dir = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        failures(&Store::open(dir.path())?)?;
        assert_eq!(dir.path().read_dir()?.count(), 0);
        Ok(())
    }

    fn failures(store: &Store) -> io::Result<()> {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("transfer interrupted"))
            }
        }
        let prefix = &b"prefix"[..];
        let error = store
            .write(Storage::Durable, prefix.chain(prefix), 6)
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        assert!(
            store
                .write(Storage::Staging, prefix.chain(Broken), 9)
                .is_err()
        );
        assert!(store.write(Storage::Cache, io::empty(), 7).is_err());
        assert_eq!(store.usage()?, Usage::default());
        Ok(())
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod audio;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) mod video;

const FPS: u32 = 25;
const FRAMES: u32 = 60;
const VIDEO_MS: u32 = 10000;
const VIDEO_PIXELS: u32 = 262144;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod images;

const AUDIO_SECONDS: u64 = 60;
const MAX_AXIS: u32 = 8192;
const PIXELS: u32 = 4_194_304;

pub(crate) fn limits() -> serde_json::Value {
    serde_json::json!({
        "description_limit":DESCRIPTION_LIMIT,"supported_mime_types":["image/jpeg","image/png","audio/wav","video/x-yuv4mpeg","image/gif"],
        "image_size_limit":UPLOAD_LIMIT,"image_matrix_limit":PIXELS,"image_max_dimension":MAX_AXIS,
        "audio_size_limit":UPLOAD_LIMIT,"audio_duration_limit":AUDIO_SECONDS,
        "video_size_limit":UPLOAD_LIMIT,"video_frame_rate_limit":FPS,"video_matrix_limit":VIDEO_PIXELS,"video_duration_limit":VIDEO_MS/1000,"video_frame_limit":FRAMES
    })
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Store {
    /// Keep a cursor between batches. Wait well beyond transfer and lease
    /// deadlines before checking an object against the database.
    pub(crate) fn scan(&self, cursor: Option<Cursor>) -> io::Result<(Option<Cursor>, Vec<String>)> {
        let (root, mut dir) = match (&self.0, cursor) {
            (Backend::Bucket(bucket), None) => return bucket.scan(None),
            (Backend::Bucket(bucket), Some(Cursor::Bucket(token))) => {
                return bucket.scan(Some(token));
            }
            (Backend::Local(dir), None) => (dir, fs::Dir::read_from(dir)?),
            (Backend::Local(dir), Some(Cursor::Local(cursor))) => (dir, cursor),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        let mut keys = Vec::new();
        let cutoff = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs() as i64
            - 86400;
        for _ in 0..64 {
            let Some(entry) = dir.next() else {
                return Ok((None, keys));
            };
            let Some(key) = entry?.file_name().to_str().ok().and_then(Key::parse) else {
                continue;
            };
            let stat = match fs::statat(root, key.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Err(rustix::io::Errno::NOENT) => continue,
                other => other?,
            };
            if fs::FileType::from_raw_mode(stat.st_mode) == fs::FileType::RegularFile
                && stat.st_mtime < cutoff
            {
                keys.push(key.0);
            }
        }
        Ok((Some(Cursor::Local(dir)), keys))
    }
}
