// SPDX-License-Identifier: Apache-2.0
//! Synchronous native VFS adapter. The guest's path and drive policy stays in
//! hle_vfs. Only game directories on the console card may be opened here.
use super::{
    io::{ErrorKind, Read, Result, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use alloc::{string::String, vec::Vec};
use three_dos::{fs as sd, time_us};

// Accumulate controller-facing calls separately from guest execution and
// from USB traffic. Read time excludes buffer allocation and directory scans.
#[derive(Clone, Copy)]
struct IoStats {
    bytes: u64,
    reads: u32,
    read_us: u64,
    seek_us: u64,
    lookup_us: u64,
}
static STATS: spin::Mutex<IoStats> = spin::Mutex::new(IoStats {
    bytes: 0,
    reads: 0,
    read_us: 0,
    seek_us: 0,
    lookup_us: 0,
});

fn lookup<T>(op: impl FnOnce() -> T) -> T {
    let start = time_us();
    let result = op();
    STATS.lock().lookup_us += time_us().wrapping_sub(start) as u64;
    result
}

fn record_read(start: u32, count: usize) {
    let mut stats = STATS.lock();
    stats.reads += 1;
    stats.bytes += count as u64;
    stats.read_us += time_us().wrapping_sub(start) as u64;
}

pub fn report() {
    let stats = *STATS.lock();
    eprintln!(
        "sd bytes={} calls={} read_us={} seek_us={} lookup_us={}",
        stats.bytes, stats.reads, stats.read_us, stats.seek_us, stats.lookup_us,
    );
}

// A 3DOX launch owns one guest. Restrict host paths to its directory and
// sibling assets named by the App DB, even for an EXE chosen outside the
// default games directory. Never make the entire console SD a guest drive.
static ROOTS: spin::Once<Vec<PathBuf>> = spin::Once::new();

pub(super) fn select_game(exe: &Path) -> Result<()> {
    let dir = exe.parent().ok_or(ErrorKind::InvalidInput)?;
    if !exe.is_absolute()
        || exe.as_str()[1..]
            .split('/')
            .any(|p| matches!(p, "" | "." | ".."))
    {
        return Err(ErrorKind::InvalidInput.into());
    }
    ROOTS.call_once(|| {
        let mut roots = if dir.as_str() == "/" {
            vec![exe.to_path_buf(), exe.with_extension("wemu.aot")]
        } else {
            vec![dir.to_path_buf()]
        };
        if let (Some(parent), Some(app)) =
            (dir.parent(), crate::app_db::find_by_exe_path(exe.as_str()))
        {
            for asset in app.required_assets {
                if asset.asset_type == "directory"
                    && asset.locator == "named-directory"
                    && asset.mount.is_some()
                {
                    roots.push(parent.join(asset.name));
                }
            }
        }
        roots
    });
    Ok(())
}

fn name(path: &Path) -> Result<&str> {
    let raw = path.as_str();
    if !ROOTS
        .get()
        .is_some_and(|roots| roots.iter().any(|root| path.starts_with(root)))
    {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(raw)
}

#[derive(Clone, Copy)]
pub struct Metadata {
    size: u32,
    directory: bool,
    readonly: bool,
}
impl Metadata {
    pub fn len(&self) -> u64 {
        self.size as u64
    }
    pub fn is_dir(&self) -> bool {
        self.directory
    }
    pub fn permissions(&self) -> Permissions {
        Permissions(self.readonly)
    }
}
impl From<sd::DirEntry> for Metadata {
    fn from(e: sd::DirEntry) -> Self {
        Self {
            size: e.size,
            directory: e.is_dir(),
            readonly: e.is_read_only(),
        }
    }
}
pub fn metadata(path: &Path) -> Result<Metadata> {
    let path = name(path)?;
    Ok(lookup(|| sd::metadata(path))?.into())
}
pub struct Permissions(bool);
impl Permissions {
    pub fn readonly(&self) -> bool {
        self.0
    }
    pub fn set_readonly(&mut self, value: bool) {
        self.0 = value;
    }
}
pub fn set_permissions(path: &Path, requested: Permissions) -> Result<()> {
    if metadata(path)?.readonly == requested.0 {
        Ok(())
    } else {
        Err(ErrorKind::PermissionDenied.into())
    }
}

#[derive(Debug)]
pub struct File {
    inner: sd::File,
    readonly: bool,
}
impl File {
    pub fn create(path: &Path) -> Result<Self> {
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
    }
    pub fn metadata(&self) -> Result<Metadata> {
        Ok(Metadata {
            size: self.inner.len(),
            directory: false,
            readonly: self.readonly,
        })
    }
    pub fn set_permissions(&self, p: Permissions) -> Result<()> {
        if self.readonly == p.0 {
            Ok(())
        } else {
            Err(ErrorKind::PermissionDenied.into())
        }
    }
    pub fn set_len(&mut self, len: u64) -> Result<()> {
        Ok(self
            .inner
            .set_len(len.try_into().map_err(|_| ErrorKind::InvalidInput)?)?)
    }
}
impl Read for File {
    fn read(&mut self, dest: &mut [u8]) -> Result<usize> {
        let start = time_us();
        let count = self.inner.read(dest)?;
        record_read(start, count);
        Ok(count)
    }
    fn read_to_end(&mut self, dest: &mut Vec<u8>) -> Result<usize> {
        let len = self.inner.len().saturating_sub(self.inner.position()?) as usize;
        dest.try_reserve_exact(len)
            .map_err(|_| ErrorKind::OutOfMemory)?;
        let start = dest.len();
        dest.resize(start + len, 0);
        let begin = time_us();
        self.inner.read_exact(&mut dest[start..])?;
        record_read(begin, len);
        Ok(len)
    }
}
impl Seek for File {
    fn seek(&mut self, pos: SeekFrom) -> Result<u64> {
        let from = match pos {
            SeekFrom::Start(n) => {
                sd::SeekFrom::Start(n.try_into().map_err(|_| ErrorKind::InvalidInput)?)
            }
            SeekFrom::Current(n) => sd::SeekFrom::Current(n),
            SeekFrom::End(n) => sd::SeekFrom::End(n),
        };
        let start = time_us();
        let result = self.inner.seek(from);
        STATS.lock().seek_us += time_us().wrapping_sub(start) as u64;
        Ok(result? as u64)
    }
    fn stream_position(&mut self) -> Result<u64> {
        Ok(self.inner.position()? as u64)
    }
}
impl Write for File {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        Ok(self.inner.write(data)?)
    }
    fn write_all(&mut self, data: &[u8]) -> Result<()> {
        Ok(self.inner.write_all(data)?)
    }
    fn flush(&mut self) -> Result<()> {
        Ok(self.inner.sync_all()?)
    }
}
#[derive(Default)]
pub struct OpenOptions {
    read: bool,
    write: bool,
    create: bool,
    new: bool,
    truncate: bool,
}
impl OpenOptions {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn read(&mut self, v: bool) -> &mut Self {
        self.read = v;
        self
    }
    pub fn write(&mut self, v: bool) -> &mut Self {
        self.write = v;
        self
    }
    pub fn create(&mut self, v: bool) -> &mut Self {
        self.create = v;
        self
    }
    pub fn create_new(&mut self, v: bool) -> &mut Self {
        self.new = v;
        self
    }
    pub fn truncate(&mut self, v: bool) -> &mut Self {
        self.truncate = v;
        self
    }
    pub fn open(&self, path: &Path) -> Result<File> {
        let raw = name(path)?;
        lookup(|| self.open_inner(raw))
    }
    fn open_inner(&self, raw: &str) -> Result<File> {
        let current = match sd::metadata(raw) {
            Ok(info) if info.is_dir() => return Err(ErrorKind::IsADirectory.into()),
            Ok(info) => Some(info),
            Err(sd::Error::NotFound) if self.create || self.new => None,
            Err(err) => return Err(err.into()),
        };
        let inner = if self.write {
            if self.new || current.is_none() {
                sd::File::create_new(raw)?.close()?;
            }
            let mut file = sd::File::open_rw(raw)?;
            if self.truncate {
                file.set_len(0)?;
            }
            file
        } else if self.read {
            sd::File::open(raw)?
        } else {
            return Err(ErrorKind::InvalidInput.into());
        };
        Ok(File {
            inner,
            readonly: current.is_some_and(|m| m.is_read_only()),
        })
    }
}

pub fn read(path: &Path) -> Result<Vec<u8>> {
    let mut file = OpenOptions::new().read(true).open(path)?;
    let mut result = Vec::new();
    file.read_to_end(&mut result)?;
    file.inner.close()?;
    Ok(result)
}
pub fn read_to_string(path: &Path) -> Result<String> {
    String::from_utf8(read(path)?).map_err(|_| ErrorKind::InvalidInput.into())
}
pub fn create_dir(path: &Path) -> Result<()> {
    Ok(sd::create_dir(name(path)?)?)
}
pub fn create_dir_all(path: &Path) -> Result<()> {
    if metadata(path).is_ok_and(|m| m.is_dir()) {
        return Ok(());
    }
    if let Some(p) = path.parent() {
        create_dir_all(p)?;
    }
    create_dir(path)
}
pub fn remove_dir(path: impl AsRef<Path>) -> Result<()> {
    let path = path.as_ref();
    if !metadata(path)?.is_dir() {
        return Err(ErrorKind::NotADirectory.into());
    }
    if sd::read_dir(name(path)?, &mut [])? != 0 {
        return Err(ErrorKind::DirectoryNotEmpty.into());
    }
    Ok(sd::remove(name(path)?)?)
}
pub fn remove_file(path: &Path) -> Result<()> {
    if metadata(path)?.is_dir() {
        return Err(ErrorKind::IsADirectory.into());
    }
    Ok(sd::remove(name(path)?)?)
}
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<()> {
    Ok(sd::rename(name(from.as_ref())?, name(to.as_ref())?)?)
}

pub struct DirEntry {
    path: PathBuf,
    info: sd::DirEntry,
}
impl DirEntry {
    pub fn file_name(&self) -> &str {
        self.info.name()
    }
    pub fn metadata(&self) -> Result<Metadata> {
        Ok(self.info.into())
    }
    pub fn path(&self) -> PathBuf {
        self.path.join(self.file_name())
    }
}
pub fn read_dir(path: &Path) -> Result<impl Iterator<Item = Result<DirEntry>>> {
    let path = path.to_path_buf();
    let mut entries = vec![sd::DirEntry::EMPTY; 64];
    let raw = name(&path)?;
    let count = lookup(|| sd::read_dir(raw, &mut entries))?;
    if count > entries.len() {
        entries.resize(count, sd::DirEntry::EMPTY);
        if lookup(|| sd::read_dir(raw, &mut entries))? != count {
            return Err(ErrorKind::Other.into());
        }
    }
    entries.truncate(count);
    Ok(entries.into_iter().map(move |info| {
        Ok(DirEntry {
            path: path.clone(),
            info,
        })
    }))
}
