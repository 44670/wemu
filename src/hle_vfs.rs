struct FindEntry {
    name: String,
    attrs: u32,
    size: u64,
}

type VfsResult<T> = std::result::Result<T, u32>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VfsAction {
    Complete,
    Pending(u32),
}

/// A validated change stays private until storage acknowledges the request.
enum VfsMutation {
    CreateFile {
        display: String,
        access: u32,
        attrs: u32,
        last_error: Option<u32>,
    },
    ResizeFile {
        size: u64,
        open: Option<(u32, Option<u32>)>,
    },
    RenameFile {
        target: String,
        display: String,
    },
    DeleteFile,
    CreateDirectory {
        display: String,
    },
    RemoveDirectory,
    SetAttributes {
        attrs: u32,
    },
}

enum VfsOpen {
    Ready(FileHandle, Option<u32>),
    Pending(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VfsMetadata {
    attrs: u32,
    size: u64,
}

/// Namespace metadata is independent of byte storage so empty directories survive.
struct VfsNode {
    display_path: String,
    attrs: u32,
}

enum FileOpen {
    Opened(u32),
    Failed(u32),
    Pending(u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DriveDevice {
    Fixed,
    Cdrom,
    Virtual,
}

impl DriveDevice {
    fn from_app_db(value: &str) -> Self {
        match value {
            "cdrom" => Self::Cdrom,
            "virtual" => Self::Virtual,
            _ => Self::Fixed,
        }
    }

    fn win32_drive_type(self, drive: char) -> u32 {
        match self {
            Self::Cdrom => 5,
            Self::Fixed | Self::Virtual => {
                if matches!(drive, 'A' | 'B') {
                    2
                } else {
                    3
                }
            }
        }
    }

    fn volume_name(self) -> &'static str {
        match self {
            Self::Cdrom => "WEMU_CD",
            Self::Fixed | Self::Virtual => "WEMU",
        }
    }
}

struct DriveTable {
    mounts: [Option<PathBuf>; 26],
    devices: [DriveDevice; 26],
    virtual_present: [bool; 26],
    aliases: [Option<String>; 26],
}

impl Default for DriveTable {
    fn default() -> Self {
        Self {
            mounts: std::array::from_fn(|_| None),
            devices: [DriveDevice::Fixed; 26],
            virtual_present: [false; 26],
            aliases: std::array::from_fn(|_| None),
        }
    }
}

impl DriveTable {
    fn set_mount(&mut self, idx: usize, path: PathBuf) {
        self.mounts[idx] = Some(path);
        self.aliases[idx] = None;
    }

    fn set_device(&mut self, idx: usize, device: DriveDevice) {
        self.devices[idx] = device;
    }

    fn set_alias(&mut self, idx: usize, target_key: String, device: DriveDevice) {
        self.aliases[idx] = Some(target_key);
        self.devices[idx] = device;
    }

    fn mounted_at(&self, idx: usize) -> bool {
        self.mounts[idx].is_some() || self.virtual_present[idx] || self.aliases[idx].is_some()
    }

    fn device_at(&self, idx: usize) -> DriveDevice {
        self.devices[idx]
    }

    fn alias_at(&self, idx: usize) -> Option<&str> {
        self.aliases[idx].as_deref()
    }

    fn mark_virtual_present(&mut self, idx: usize) {
        self.virtual_present[idx] = true;
    }

    fn host_root_at(&self, idx: usize) -> Option<&PathBuf> {
        self.mounts[idx].as_ref()
    }
}

#[derive(Clone, Copy)]
struct AsyncVfsEntry {
    size: u64,
    writable: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum PendingVfsRequestKind {
    Read = 1,
    Write = 2,
    CreateFile = 3,
    ResizeFile = 4,
    RenameFile = 5,
    DeleteFile = 6,
    CreateDirectory = 7,
    RemoveDirectory = 8,
    SetAttributes = 9,
}

struct PendingVfsRequest {
    id: u32,
    kind: PendingVfsRequestKind,
    path: String,
    offset: u64,
    len: u32,
    data: Vec<u8>,
    file_handle: u32,
    file_serial: u64,
    file_idle: Option<ObjectRef>,
    mutation: Option<VfsMutation>,
}

struct VfsIoCompletion {
    handle: u32,
    serial: u64,
    key: String,
    offset: u64,
    write: bool,
}

pub(crate) struct CompletedVfsRequest {
    pub(crate) id: u32,
    pub(crate) status: u32,
    pub(crate) transferred: u32,
    pub(crate) data: Vec<u8>,
    pub(crate) value: u32,
    pub(crate) success_error: Option<u32>,
    opened: Option<FileHandle>,
    idle: Option<ObjectRef>,
    io: Option<VfsIoCompletion>,
}

struct Vfs {
    drive_table: DriveTable,
    cwd_drive: char,
    cwd_path: String,
    cwd_by_drive: [String; 26],
    enabled: bool,
    files: HashMap<String, Rc<RefCell<Vec<u8>>>>,
    async_entries: HashMap<String, AsyncVfsEntry>,
    nodes: HashMap<String, VfsNode>,
    hidden: std::collections::HashSet<String>,
    async_writable: bool,
    async_mode: bool,
    next_request_id: u32,
    pending_requests: HashMap<u32, PendingVfsRequest>,
    queued_requests: std::collections::VecDeque<u32>,
    completed_requests: Vec<CompletedVfsRequest>,
}

struct FindEntriesResult {
    dir_raw: String,
    pattern: String,
    host_dir: Option<PathBuf>,
    entries: Vec<FindEntry>,
}

impl Default for Vfs {
    fn default() -> Self {
        Self {
            drive_table: DriveTable::default(),
            cwd_drive: 'C',
            cwd_path: "\\".to_string(),
            cwd_by_drive: std::array::from_fn(|_| "\\".to_string()),
            enabled: false,
            files: HashMap::new(),
            async_entries: HashMap::new(),
            nodes: HashMap::new(),
            hidden: std::collections::HashSet::new(),
            async_writable: false,
            async_mode: false,
            next_request_id: 1,
            pending_requests: HashMap::new(),
            queued_requests: std::collections::VecDeque::new(),
            completed_requests: Vec::new(),
        }
    }
}

impl Vfs {
    fn next_pending_request(&self) -> Option<&PendingVfsRequest> {
        self.queued_requests.front().and_then(|id| self.pending_requests.get(id))
    }

    fn insert_pending_request(&mut self, request: PendingVfsRequest) {
        let id = request.id;
        assert!(self.pending_requests.insert(id, request).is_none(), "unique VFS request ID");
        self.queued_requests.push_back(id);
    }

    fn start_request(&mut self, id: u32) -> bool {
        if self.queued_requests.front().copied() != Some(id) { return false; }
        self.queued_requests.pop_front();
        true
    }

    fn open_file(
        &mut self,
        raw: &str,
        access: u32,
        creation: u32,
        flags: u32,
    ) -> VfsResult<VfsOpen> {
        self.validate_path(raw)?;
        if !(1..=5).contains(&creation) {
            return Err(87);
        }
        // Cache hints do not change the modeled byte semantics. Special handles
        // (overlapped, delete-on-close, directory, devices) need separate support.
        if flags & !(0x0800_0000 | 0x1000_0000 | 0x100 | 0x80 | 0x27) != 0 {
            return Err(50);
        }
        let writes = access_writes(access);
        let reads = access_reads(access);
        let key = self.key(raw);
        self.check_pending_namespace(&key)?;
        let display = self.alias_display_path(&key, &self.resolve(raw).display_path());
        let existing = match self.metadata(raw) {
            Ok(meta) => Some(meta),
            Err(2 | 3) => None,
            Err(error) => return Err(error),
        };
        if creation == 1 && existing.is_some() {
            return Err(80);
        }
        if matches!(creation, 3 | 5) && existing.is_none() {
            return Err(self.metadata(raw).err().unwrap_or(2));
        }
        if creation == 5 && access & 0x4000_0000 == 0 {
            return Err(87);
        }
        if existing.is_some_and(|meta| meta.attrs & 0x10 != 0) {
            return Err(5);
        }
        let truncate = existing.is_some() && matches!(creation, 2 | 5);
        if (writes || truncate) && existing.is_some_and(|meta| meta.attrs & 1 != 0) {
            return Err(5);
        }
        if existing.is_none() {
            let parent = parent_guest_key(&key).ok_or(5u32)?;
            self.directory(&parent)
                .map_err(|err| if err == 267 { 3 } else { err })?;
        }
        let error = matches!(creation, 2 | 4).then_some(if existing.is_some() { 183 } else { 0 });
        let attrs = existing.map_or((flags & 0x27) | 0x20, |meta| meta.attrs);
        let asynchronous = self.async_entries.contains_key(&key)
            || (self.enabled && self.async_mode && !self.files.contains_key(&key));
        if asynchronous {
            let writable = self.async_writable
                || self
                    .async_entries
                    .get(&key)
                    .is_some_and(|entry| entry.writable);
            if (writes || truncate || existing.is_none()) && !writable {
                return Err(5);
            }
            if existing.is_none() || truncate {
                let mutation = if existing.is_none() {
                    VfsMutation::CreateFile {
                        display,
                        access,
                        attrs,
                        last_error: error,
                    }
                } else {
                    VfsMutation::ResizeFile {
                        size: 0,
                        open: Some((access, error)),
                    }
                };
                let VfsAction::Pending(id) = self.queue_mutation(key, mutation)? else {
                    unreachable!()
                };
                return Ok(VfsOpen::Pending(id));
            }
            let file =
                FileHandle::async_file(key, existing.expect("existing async open").size, writes);
            return Ok(VfsOpen::Ready(file_with_access(file, access), error));
        }
        let scratch_parent = !self.enabled
            && parent_guest_key(&key).is_some_and(|parent| {
                self.directory_exists_key(&parent)
                    && self
                        .host_path(&parent)
                        .is_ok_and(|path| case_insensitive_existing_path(&path).is_none())
            });
        if self.enabled
            || self.files.contains_key(&key)
            || self.hidden.contains(&key)
            || (existing.is_none() && scratch_parent)
        {
            let data = self
                .files
                .entry(key.clone())
                .or_insert_with(|| Rc::new(RefCell::new(Vec::new())))
                .clone();
            if truncate {
                data.borrow_mut().clear();
            }
            if existing.is_none() || truncate {
                self.register_node(display, (attrs & !0x80) | 0x20);
            }
            return Ok(VfsOpen::Ready(
                file_with_access(FileHandle::memory(key, data, writes), access),
                error,
            ));
        }
        let path = self.host_path(raw)?;
        let direct = case_insensitive_existing_path(&path);
        let selected = host_file_candidates(raw, &path, false)
            .into_iter()
            .find(|path| path.exists());
        if (writes || truncate) && direct.is_none() && selected.is_some() {
            // Legacy flattened media/data is an immutable base for this guest
            // spelling. Writes use a private copy instead of altering the base.
            let bytes = if truncate {
                Vec::new()
            } else {
                let source = selected.as_ref().expect("selected legacy source");
                fs::read(source).map_err(|err| vfs_io_error(&err, source))?
            };
            let data = Rc::new(RefCell::new(bytes));
            self.files.insert(key.clone(), data.clone());
            self.register_node(
                display,
                if truncate {
                    (attrs & !0x80) | 0x20
                } else {
                    attrs
                },
            );
            return Ok(VfsOpen::Ready(
                file_with_access(FileHandle::memory(key, data, writes), access),
                error,
            ));
        }
        let selected = match selected {
            Some(path) => path,
            None => self.host_destination(raw)?,
        };
        let mut options = OpenOptions::new();
        options
            .read(reads || !writes)
            .write(writes || existing.is_none() || truncate);
        match creation {
            1 => {
                options.create_new(true);
            }
            2 => {
                options.create(true).truncate(true);
            }
            4 if existing.is_none() => {
                options.create(true);
            }
            5 => {
                options.truncate(true);
            }
            _ => {}
        }
        let file = options.open(&selected).map_err(|err| {
            if creation == 1 && err.kind() == std::io::ErrorKind::AlreadyExists {
                80
            } else {
                vfs_io_error(&err, &selected)
            }
        })?;
        if existing.is_none() || truncate {
            self.register_node(display, (attrs & !0x80) | 0x20);
        }
        if existing.is_none() && attrs & 1 != 0 {
            let mut permissions = file
                .metadata()
                .map_err(|err| vfs_io_error(&err, &selected))?
                .permissions();
            permissions.set_readonly(true);
            file.set_permissions(permissions)
                .map_err(|err| vfs_io_error(&err, &selected))?;
        }
        Ok(VfsOpen::Ready(
            file_with_access(FileHandle::host(key, file, writes), access),
            error,
        ))
    }

    fn set_attributes(&mut self, raw: &str, attrs: u32) -> VfsResult<VfsAction> {
        let meta = self.metadata(raw)?;
        if attrs & !(0x80 | 0x10 | 0x27) != 0 {
            return Err(50);
        }
        let attrs = (attrs & 0x27) | (meta.attrs & 0x10);
        let attrs = if attrs == 0 { 0x80 } else { attrs };
        let key = self.key(raw);
        if self.async_entries.contains_key(&key)
            || (self.enabled && self.async_mode && meta.attrs & 0x10 != 0)
        {
            if !self.async_writable {
                return Err(5);
            }
            return self.queue_mutation(key, VfsMutation::SetAttributes { attrs });
        }
        if !self.enabled && !self.files.contains_key(&key) && meta.attrs & 0x10 == 0 {
            let path = self.host_path(raw)?;
            let path = case_insensitive_existing_path(&path).unwrap_or(path);
            let mut permissions = fs::metadata(&path)
                .map_err(|err| vfs_io_error(&err, &path))?
                .permissions();
            if attrs & 1 != 0 {
                permissions.set_readonly(true);
            } else {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    permissions.set_mode(permissions.mode() | 0o200);
                }
                #[cfg(not(unix))]
                permissions.set_readonly(false);
            }
            fs::set_permissions(&path, permissions).map_err(|err| vfs_io_error(&err, &path))?;
        }
        let display = self
            .nodes
            .get(&key)
            .map(|node| node.display_path.clone())
            .unwrap_or_else(|| self.alias_display_path(&key, &self.resolve(raw).display_path()));
        self.register_node(display, attrs);
        Ok(VfsAction::Complete)
    }

    fn check_pending_namespace(&self, key: &str) -> VfsResult<()> {
        // An uncommitted namespace change reserves its affected names. Other
        // threads may use independent files, but cannot open a disappearing
        // name or validate two creates against the same old metadata.
        let overlaps = |other: &str| {
            key == other
                || key.strip_prefix(other).is_some_and(|suffix| suffix.starts_with('\\'))
                || other.strip_prefix(key).is_some_and(|suffix| suffix.starts_with('\\'))
        };
        if self.pending_requests.values().any(|request| {
            request.mutation.as_ref().is_some_and(|mutation| {
                overlaps(&request.path)
                    || matches!(mutation, VfsMutation::RenameFile { target, .. } if overlaps(target))
            })
        }) { Err(32) } else { Ok(()) }
    }

    fn queue_mutation(&mut self, key: String, mutation: VfsMutation) -> VfsResult<VfsAction> {
        self.check_pending_namespace(&key)?;
        if let VfsMutation::RenameFile { target, .. } = &mutation {
            self.check_pending_namespace(target)?;
        }
        let kind = match &mutation {
            VfsMutation::CreateFile { .. } => PendingVfsRequestKind::CreateFile,
            VfsMutation::ResizeFile { .. } => PendingVfsRequestKind::ResizeFile,
            VfsMutation::RenameFile { .. } => PendingVfsRequestKind::RenameFile,
            VfsMutation::DeleteFile => PendingVfsRequestKind::DeleteFile,
            VfsMutation::CreateDirectory { .. } => PendingVfsRequestKind::CreateDirectory,
            VfsMutation::RemoveDirectory => PendingVfsRequestKind::RemoveDirectory,
            VfsMutation::SetAttributes { .. } => PendingVfsRequestKind::SetAttributes,
        };
        let offset = match &mutation {
            VfsMutation::ResizeFile { size, .. } => *size,
            _ => 0,
        };
        let id = self.alloc_request_id();
        self.insert_pending_request(PendingVfsRequest {
            id,
            kind,
            path: key,
            offset,
            len: 0,
            data: Vec::new(),
            file_handle: 0,
            file_serial: 0,
            file_idle: None,
            mutation: Some(mutation),
        });
        Ok(VfsAction::Pending(id))
    }

    fn pending_target(&self) -> &[u8] {
        match self.next_pending_request()
            .and_then(|req| req.mutation.as_ref())
        {
            Some(VfsMutation::RenameFile { target, .. }) => target.as_bytes(),
            _ => &[],
        }
    }

    fn pending_display(&self) -> &[u8] {
        let Some(req) = self.next_pending_request() else {
            return &[];
        };
        match req.mutation.as_ref() {
            Some(
                VfsMutation::CreateFile { display, .. }
                | VfsMutation::RenameFile { display, .. }
                | VfsMutation::CreateDirectory { display },
            ) => display.as_bytes(),
            _ => self
                .nodes
                .get(&req.path)
                .map_or(req.path.as_bytes(), |node| node.display_path.as_bytes()),
        }
    }

    fn pending_attrs(&self) -> u32 {
        let Some(req) = self.next_pending_request() else {
            return 0;
        };
        match req.mutation.as_ref() {
            Some(VfsMutation::CreateFile { attrs, .. } | VfsMutation::SetAttributes { attrs }) => {
                *attrs
            }
            Some(VfsMutation::CreateDirectory { .. }) => 0x10,
            _ => {
                let attrs = self.metadata_key(&req.path).map_or(0x80, |meta| meta.attrs);
                if matches!(
                    req.kind,
                    PendingVfsRequestKind::Write | PendingVfsRequestKind::ResizeFile
                ) {
                    (attrs & !0x80) | 0x20
                } else {
                    attrs
                }
            }
        }
    }

    fn commit_mutation(
        &mut self,
        key: &str,
        mutation: VfsMutation,
    ) -> (Option<FileHandle>, Option<u32>) {
        match mutation {
            VfsMutation::CreateFile {
                display,
                access,
                attrs,
                last_error,
            } => {
                self.files.remove(key);
                self.insert_async_file(key.to_string(), 0, true);
                self.register_node(display, attrs);
                (
                    Some(file_with_access(
                        FileHandle::async_file(key.to_string(), 0, access_writes(access)),
                        access,
                    )),
                    last_error,
                )
            }
            VfsMutation::ResizeFile { size, open } => {
                self.files.remove(key); // Drop a preloaded PE byte copy after storage changes.
                self.async_entries
                    .get_mut(key)
                    .expect("validated async resize")
                    .size = size;
                if let Some(node) = self.nodes.get_mut(key) {
                    node.attrs = (node.attrs & !0x80) | 0x20;
                }
                match open {
                    Some((access, error)) => (
                        Some(file_with_access(
                            FileHandle::async_file(key.to_string(), size, access_writes(access)),
                            access,
                        )),
                        error,
                    ),
                    None => (None, None),
                }
            }
            VfsMutation::RenameFile { target, display } => {
                let attrs = self
                    .metadata_key(key)
                    .expect("validated rename source")
                    .attrs;
                let entry = self
                    .async_entries
                    .remove(key)
                    .expect("validated async rename");
                self.async_entries.insert(target.clone(), entry);
                if let Some(bytes) = self.files.remove(key) {
                    self.files.insert(target.clone(), bytes);
                } else {
                    self.files.remove(&target);
                }
                self.nodes.remove(key);
                self.register_node(display, attrs);
                (None, None)
            }
            VfsMutation::DeleteFile => {
                self.async_entries.remove(key);
                self.files.remove(key);
                self.nodes.remove(key);
                (None, None)
            }
            VfsMutation::CreateDirectory { display } => {
                self.register_node(display, 0x10);
                (None, None)
            }
            VfsMutation::RemoveDirectory => {
                self.nodes.remove(key);
                (None, None)
            }
            VfsMutation::SetAttributes { attrs } => {
                self.nodes.get_mut(key).expect("validated attributes").attrs = attrs;
                (None, None)
            }
        }
    }

    fn resolve(&self, raw: &str) -> GuestPath {
        GuestPath::resolve_with_drive_cwd(raw, self.cwd_drive, |drive| {
            if drive == self.cwd_drive {
                &self.cwd_path
            } else {
                drive_index(drive).map_or("\\", |idx| self.cwd_by_drive[idx].as_str())
            }
        })
    }

    fn key(&self, raw: &str) -> String {
        self.apply_alias(self.resolve(raw).key())
    }

    fn apply_alias(&self, key: String) -> String {
        let Some(idx) = key.chars().next().and_then(drive_index) else {
            return key;
        };
        let Some(alias) = self.drive_table.alias_at(idx) else {
            return key;
        };
        if key.len() == 3 {
            alias.to_string()
        } else {
            join_guest_key(alias, &key[3..])
        }
    }

    fn validate_path(&self, raw: &str) -> VfsResult<()> {
        let normalized = raw.replace('/', "\\");
        if normalized.is_empty() || normalized.starts_with("\\\\") {
            return Err(123); // ERROR_INVALID_NAME; UNC/device paths are not modeled.
        }
        let path = self.resolve(raw);
        if drive_index(path.drive()).is_none()
            || path
                .components()
                .iter()
                .any(|part| part.contains([':', '*', '?', '\0']))
        {
            return Err(123);
        }
        Ok(())
    }

    fn host_path(&self, raw: &str) -> VfsResult<PathBuf> {
        let resolved = self.resolve(raw);
        let key = self.key(raw);
        let display = resolved.display_path();
        let display = self.alias_display_path(&key, &display);
        let path = GuestPath::resolve(&display, 'C', "\\");
        let idx = drive_index(path.drive()).ok_or(123u32)?;
        let root = self.drive_table.host_root_at(idx).ok_or(3u32)?;
        Ok(path.append_to_host_root(root.clone()))
    }

    fn register_node(&mut self, display_path: String, attrs: u32) {
        let key = display_path.to_ascii_lowercase();
        self.hidden.remove(&key);
        let mut parent = parent_guest_key(&display_path);
        while let Some(path) = parent {
            parent = parent_guest_key(&path);
            self.nodes
                .entry(path.to_ascii_lowercase())
                .or_insert(VfsNode {
                    display_path: path,
                    attrs: 0x10,
                });
        }
        self.nodes.insert(
            key,
            VfsNode {
                display_path,
                attrs,
            },
        );
    }

    fn metadata_key(&self, key: &str) -> Option<VfsMetadata> {
        if self.is_hidden(key) {
            return None;
        }
        let attrs = self.nodes.get(key).map_or(0x80, |node| node.attrs);
        if let Some(data) = self.files.get(key) {
            return Some(VfsMetadata {
                attrs,
                size: data.borrow().len() as u64,
            });
        }
        if let Some(entry) = self.async_entries.get(key) {
            return Some(VfsMetadata {
                attrs,
                size: entry.size,
            });
        }
        if self.directory_exists_key(key) {
            return Some(VfsMetadata {
                attrs: self.nodes.get(key).map_or(0x10, |node| node.attrs | 0x10),
                size: 0,
            });
        }
        None
    }

    fn missing_error(&self, key: &str) -> u32 {
        if parent_guest_key(key).is_some_and(|parent| {
            self.metadata(&parent)
                .is_ok_and(|meta| meta.attrs & 0x10 != 0)
        }) {
            2
        } else {
            3
        }
    }

    fn metadata(&self, raw: &str) -> VfsResult<VfsMetadata> {
        self.validate_path(raw)?;
        let key = self.key(raw);
        if self.is_hidden(&key) {
            return Err(self.missing_error(&key));
        }
        if let Some(meta) = self.metadata_key(&key) {
            return Ok(meta);
        }
        if self.enabled {
            return Err(self.missing_error(&key));
        }
        let path = self.host_path(raw)?;
        let resolved = host_file_candidates(raw, &path, false)
            .into_iter()
            .find(|p| p.exists())
            .unwrap_or(path);
        fs::metadata(&resolved)
            .map(|meta| VfsMetadata {
                attrs: self.host_attributes(&key, &meta),
                size: if meta.is_dir() { 0 } else { meta.len() },
            })
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    self.missing_error(&key)
                } else {
                    vfs_io_error(&err, &resolved)
                }
            })
    }

    fn directory(&self, raw: &str) -> VfsResult<()> {
        let meta = self
            .metadata(raw)
            .map_err(|err| if err == 2 { 3 } else { err })?;
        if meta.attrs & 0x10 == 0 {
            Err(267)
        } else {
            Ok(())
        }
    }

    fn host_attributes(&self, key: &str, meta: &fs::Metadata) -> u32 {
        let attrs = self
            .nodes
            .get(key)
            .map_or(if meta.is_dir() { 0x10 } else { 0x80 }, |node| node.attrs);
        if !meta.is_dir() && meta.permissions().readonly() {
            (attrs & !0x80) | 1
        } else {
            attrs
        }
    }

    fn is_hidden(&self, key: &str) -> bool {
        self.hidden.iter().any(|hidden| {
            key == hidden
                || key
                    .strip_prefix(hidden)
                    .is_some_and(|suffix| suffix.starts_with('\\'))
        })
    }

    fn create_directory(&mut self, raw: &str) -> VfsResult<VfsAction> {
        self.validate_path(raw)?;
        match self.metadata(raw) {
            Ok(_) => return Err(183),
            Err(2 | 3) => {}
            Err(error) => return Err(error),
        }
        let key = self.key(raw);
        let parent = parent_guest_key(&key).ok_or(5u32)?;
        self.directory(&parent)
            .map_err(|err| if err == 267 { 3 } else { err })?;
        if self.enabled {
            let display = self.resolve(raw).display_path();
            let display = self.alias_display_path(&key, &display);
            if self.async_mode {
                if !self.async_writable {
                    return Err(5);
                }
                return self.queue_mutation(key, VfsMutation::CreateDirectory { display });
            }
            self.register_node(display, 0x10);
            Ok(VfsAction::Complete)
        } else {
            let path = self.host_destination(raw)?;
            if !self.hidden.contains(&key) || !path.is_dir() {
                fs::create_dir(&path).map_err(|err| vfs_io_error(&err, &path))?;
            }
            self.register_node(self.resolve(raw).display_path(), 0x10);
            Ok(VfsAction::Complete)
        }
    }

    fn remove_directory(&mut self, raw: &str) -> VfsResult<VfsAction> {
        self.directory(raw)?;
        let key = self.key(raw);
        if key.len() == 3 {
            return Err(5);
        }
        if key == self.key(&format!("{}:{}", self.cwd_drive, self.cwd_path)) {
            return Err(16);
        }
        if self.find_entries(&format!("{raw}\\*")).is_ok() {
            return Err(145);
        }
        if self.enabled && self.async_mode {
            if !self.async_writable {
                return Err(5);
            }
            return self.queue_mutation(key, VfsMutation::RemoveDirectory);
        }
        if !self.enabled {
            let path = self.host_path(raw)?;
            if let Some(path) = case_insensitive_existing_path(&path) {
                // A scratch directory may contain immutable entries hidden by
                // this session. Keep those bytes and remove only its guest view.
                let mut children = fs::read_dir(&path).map_err(|err| vfs_io_error(&err, &path))?;
                if children.next().is_none() {
                    fs::remove_dir(&path).map_err(|err| vfs_io_error(&err, &path))?;
                }
            }
        }
        self.nodes.remove(&key);
        self.hidden.insert(key);
        Ok(VfsAction::Complete)
    }

    fn host_destination(&self, raw: &str) -> VfsResult<PathBuf> {
        let path = self.host_path(raw)?;
        if let Some(existing) = case_insensitive_existing_path(&path) {
            return Ok(existing);
        }
        let parent = path
            .parent()
            .and_then(case_insensitive_existing_path)
            .ok_or(3u32)?;
        // Keep the requested spelling when creating a new host entry.
        let display = self.resolve(raw);
        let name = display.components().last().ok_or(5u32)?;
        Ok(parent.join(name))
    }

    fn alias_display_path(&self, key: &str, display: &str) -> String {
        if display.to_ascii_lowercase() == key {
            return display.to_string();
        }
        let name = display.rsplit('\\').next().unwrap_or("");
        parent_guest_key(key)
            .map_or_else(|| key.to_string(), |parent| join_guest_key(&parent, name))
    }

    fn delete_file(&mut self, raw: &str) -> VfsResult<VfsAction> {
        let meta = self.metadata(raw)?;
        if meta.attrs & (0x10 | 1) != 0 {
            return Err(5);
        }
        let key = self.key(raw);
        if let Some(entry) = self.async_entries.get(&key) {
            if !entry.writable && !self.async_writable {
                return Err(5);
            }
            return self.queue_mutation(key, VfsMutation::DeleteFile);
        }
        if self.files.remove(&key).is_none() {
            let path = self.host_path(raw)?;
            if let Some(path) = case_insensitive_existing_path(&path) {
                fs::remove_file(&path).map_err(|err| vfs_io_error(&err, &path))?;
            }
            // A flattened media fallback has no physical entry at this guest
            // name. Deletion hides its view without modifying the immutable base.
        }
        self.nodes.remove(&key);
        self.hidden.insert(key);
        Ok(VfsAction::Complete)
    }

    fn rename_file(&mut self, from: &str, to: Option<&str>, flags: u32) -> VfsResult<VfsAction> {
        if flags & !1 != 0 {
            return Err(120);
        }
        let to = to.ok_or(87u32)?;
        let from_meta = self.metadata(from)?;
        self.validate_path(to)?;
        if from_meta.attrs & 0x10 != 0 {
            return Err(5);
        }
        let from_key = self.key(from);
        let to_key = self.key(to);
        if from_key.as_bytes()[0] != to_key.as_bytes()[0] {
            return Err(17);
        }
        self.directory(&parent_guest_key(&to_key).ok_or(5u32)?)?;
        if from_key != to_key {
            match self.metadata(to) {
                Ok(meta) if meta.attrs & (0x10 | 1) != 0 => return Err(5),
                Ok(_) if flags & 1 == 0 => return Err(183),
                Ok(_) | Err(2) => {}
                Err(error) => return Err(error),
            }
        }
        if self.async_entries.contains_key(&from_key) {
            if !self.async_writable {
                return Err(5);
            }
            let display = self.alias_display_path(&to_key, &self.resolve(to).display_path());
            return self.queue_mutation(
                from_key,
                VfsMutation::RenameFile {
                    target: to_key,
                    display,
                },
            );
        }
        let display = self.alias_display_path(&to_key, &self.resolve(to).display_path());
        let from_path = if self.enabled {
            None
        } else {
            Some(self.host_path(from)?)
        };
        let direct = from_path
            .as_ref()
            .and_then(|path| case_insensitive_existing_path(path));
        let memory_bytes = self.files.get(&from_key).cloned();
        let memory_bytes = if memory_bytes.is_none() && direct.is_none() && !self.enabled {
            let path = from_path.as_ref().expect("native source path");
            let source = host_file_candidates(from, path, false)
                .into_iter()
                .find(|path| path.is_file())
                .ok_or(2u32)?;
            Some(Rc::new(RefCell::new(
                fs::read(&source).map_err(|err| vfs_io_error(&err, &source))?,
            )))
        } else {
            memory_bytes
        };
        if let Some(bytes) = memory_bytes {
            self.files.remove(&from_key);
            self.files.insert(to_key.clone(), bytes);
        } else {
            let source = direct.ok_or(2u32)?;
            let destination = if from_key == to_key {
                let requested = self.resolve(to);
                source
                    .parent()
                    .ok_or(5u32)?
                    .join(requested.components().last().ok_or(5u32)?)
            } else {
                self.host_destination(to)?
            };
            // Host rename replaces atomically; retain both names if it fails.
            fs::rename(&source, &destination).map_err(|err| vfs_io_error(&err, &source))?;
            self.files.remove(&to_key);
        }
        self.nodes.remove(&from_key);
        if from_key != to_key {
            self.hidden.insert(from_key);
        }
        self.register_node(display, from_meta.attrs);
        Ok(VfsAction::Complete)
    }

    fn find_entries(&self, raw: &str) -> VfsResult<FindEntriesResult> {
        let full = self.resolve(raw).display_path();
        let (dir_raw, pattern) = split_find_pattern(&full);
        self.directory(&dir_raw)?;
        let mut entries = self
            .find_entries_key(&self.key(&dir_raw))
            .unwrap_or_default();
        let host_dir = if self.enabled {
            None
        } else {
            let path = self.host_path(&dir_raw)?;
            case_insensitive_existing_path(&path)
        };
        if let Some(dir) = host_dir.as_ref() {
            let children = fs::read_dir(dir).map_err(|err| vfs_io_error(&err, dir))?;
            for child in children {
                let child = child.map_err(|err| vfs_io_error(&err, dir))?;
                let name = child.file_name().to_string_lossy().to_string();
                if self.is_hidden(&self.key(&join_guest_key(&dir_raw, &name))) {
                    continue;
                }
                let meta = child
                    .metadata()
                    .map_err(|err| vfs_io_error(&err, &child.path()))?;
                if meta.is_dir() {
                    if let Some(entry) = entries
                        .iter_mut()
                        .find(|entry| entry.name.eq_ignore_ascii_case(&name))
                    {
                        entry.name = name.clone();
                    }
                }
                push_find_entry_unique(
                    &mut entries,
                    FindEntry {
                        name,
                        attrs: self.host_attributes(
                            &self.key(&join_guest_key(
                                &dir_raw,
                                &child.file_name().to_string_lossy(),
                            )),
                            &meta,
                        ),
                        size: if meta.is_dir() { 0 } else { meta.len() },
                    },
                );
            }
        }
        entries.retain(|entry| wildcard_match_ci(&pattern, &entry.name));
        entries.sort_by_key(|entry| entry.name.to_ascii_lowercase());
        if entries.is_empty() {
            return Err(2);
        }
        Ok(FindEntriesResult {
            dir_raw,
            pattern,
            host_dir,
            entries,
        })
    }

    fn enable(&mut self) {
        self.enabled = true;
        if let Some(idx) = drive_index(self.cwd_drive) {
            self.drive_table.mark_virtual_present(idx);
        }
    }

    fn enable_async_writes(&mut self) {
        self.enable();
        self.async_writable = true;
        self.async_mode = true;
    }

    fn insert_file(&mut self, key: String, bytes: Vec<u8>) {
        self.files.insert(key, Rc::new(RefCell::new(bytes)));
    }

    fn insert_async_file(&mut self, key: String, size: u64, writable: bool) {
        self.async_mode = true;
        self.async_entries
            .insert(key, AsyncVfsEntry { size, writable });
    }

    fn note_async_write(&mut self, key: &str, offset: u64, len: usize) {
        if let Some(entry) = self.async_entries.get_mut(key) {
            entry.size = entry.size.max(offset.saturating_add(len as u64));
            entry.writable = true;
        }
    }

    fn pending_request_id(&self) -> u32 {
        self.next_pending_request().map_or(0, |req| req.id)
    }

    fn pending_request_kind(&self) -> u32 {
        self.next_pending_request()
            .map_or(0, |req| req.kind as u32)
    }

    fn pending_request_path(&self) -> &[u8] {
        self.next_pending_request()
            .map(|req| req.path.as_bytes())
            .unwrap_or(&[])
    }

    fn pending_request_offset(&self) -> u64 {
        self.next_pending_request().map_or(0, |req| req.offset)
    }

    fn pending_request_len(&self) -> u32 {
        self.next_pending_request().map_or(0, |req| req.len)
    }

    fn pending_request_data(&self) -> &[u8] {
        self.next_pending_request()
            .map(|req| req.data.as_slice())
            .unwrap_or(&[])
    }

    fn complete_request(
        &mut self,
        request_id: u32,
        status: u32,
        transferred: u32,
        data: Vec<u8>,
    ) -> bool {
        let Some(req) = self.pending_requests.get(&request_id) else {
            return false;
        };
        // Reject malformed replies without consuming the real pending request.
        let valid = match req.kind {
            PendingVfsRequestKind::Read => {
                transferred <= req.len && data.len() == transferred as usize
            }
            PendingVfsRequestKind::Write => transferred <= req.len && data.is_empty(),
            _ => transferred == 0 && data.is_empty(),
        };
        if !valid {
            return false;
        }
        let req = self.pending_requests.remove(&request_id).expect("matched request");
        self.queued_requests.retain(|&queued| queued != request_id);
        let io = if matches!(
            req.kind,
            PendingVfsRequestKind::Read | PendingVfsRequestKind::Write
        ) {
            let write = req.kind == PendingVfsRequestKind::Write;
            if write && transferred != 0 {
                self.note_async_write(&req.path, req.offset, transferred as usize);
                self.files.remove(&req.path);
                if let Some(node) = self.nodes.get_mut(&req.path) {
                    node.attrs = (node.attrs & !0x80) | 0x20;
                }
            }
            Some(VfsIoCompletion {
                handle: req.file_handle,
                serial: req.file_serial,
                key: req.path.clone(),
                offset: req.offset,
                write,
            })
        } else {
            None
        };
        let (opened, success_error) = if status == 0 {
            req.mutation.map_or((None, None), |mutation| {
                self.commit_mutation(&req.path, mutation)
            })
        } else {
            (None, None)
        };
        self.completed_requests.push(CompletedVfsRequest {
            id: request_id,
            status,
            transferred,
            data,
            value: 1,
            success_error,
            opened,
            idle: req.file_idle,
            io,
        });
        true
    }

    fn begin_read(&mut self, handle: u32, key: &str, offset: u64, len: u32) -> u32 {
        let id = self.alloc_request_id();
        self.insert_pending_request(PendingVfsRequest {
            id,
            kind: PendingVfsRequestKind::Read,
            path: key.to_string(),
            offset,
            len,
            data: Vec::new(),
            file_handle: handle,
            file_serial: 0,
            file_idle: None,
            mutation: None,
        });
        id
    }

    fn begin_write(&mut self, handle: u32, key: &str, offset: u64, data: Vec<u8>) -> u32 {
        let id = self.alloc_request_id();
        self.insert_pending_request(PendingVfsRequest {
            id,
            kind: PendingVfsRequestKind::Write,
            path: key.to_string(),
            offset,
            len: data.len() as u32,
            data,
            file_handle: handle,
            file_serial: 0,
            file_idle: None,
            mutation: None,
        });
        id
    }

    fn has_completed_request(&self, request_id: u32) -> bool {
        self.completed_requests
            .iter()
            .any(|req| req.id == request_id)
    }

    fn take_completed_request(&mut self, request_id: u32) -> Option<CompletedVfsRequest> {
        let index = self
            .completed_requests
            .iter()
            .position(|req| req.id == request_id)?;
        Some(self.completed_requests.remove(index))
    }

    fn alloc_request_id(&mut self) -> u32 {
        let id = self.next_request_id.max(1);
        self.next_request_id = self.next_request_id.checked_add(1).expect("VFS request ID exhausted");
        id
    }

    fn find_entries_key(&self, dir_key: &str) -> Option<Vec<FindEntry>> {
        let prefix = if dir_key.ends_with('\\') {
            dir_key.to_string()
        } else {
            format!("{dir_key}\\")
        };
        let mut entries = Vec::new();
        for key in self
            .nodes
            .keys()
            .chain(self.files.keys())
            .chain(self.async_entries.keys())
        {
            if let Some(meta) = self.metadata_key(key) {
                let before = entries.len();
                push_virtual_find_entry(&mut entries, &prefix, key, meta.attrs, meta.size);
                if entries.len() > before {
                    let child = join_guest_key(dir_key, &entries[before].name);
                    if let Some(node) = self.nodes.get(&child) {
                        entries[before].name = node
                            .display_path
                            .rsplit('\\')
                            .next()
                            .unwrap_or("")
                            .to_string();
                    }
                }
            }
        }
        Some(entries)
    }

    fn directory_exists_key(&self, key: &str) -> bool {
        if self.is_hidden(key) {
            return false;
        }
        if self
            .nodes
            .get(key)
            .is_some_and(|node| node.attrs & 0x10 != 0)
        {
            return true;
        }
        if key.len() == 3
            && key.ends_with('\\')
            && drive_index(key.as_bytes()[0] as char)
                .is_some_and(|idx| self.drive_table.virtual_present[idx])
        {
            return true;
        }
        let prefix = if key.ends_with('\\') {
            key.to_string()
        } else {
            format!("{key}\\")
        };
        self.files.keys().any(|file| file.starts_with(&prefix))
            || self
                .async_entries
                .keys()
                .any(|file| file.starts_with(&prefix))
    }
}

#[cfg(test)]
mod vfs_lifecycle_tests {
    use super::*;

    const FILE: &str = "C:\\Data\\File.bin";
    const TARGET: &str = "C:\\Data\\Target.bin";

    fn open(hle: &mut Hle, path: &str, access: u32) -> u32 {
        match hle.open_file_handle(path, access, 3) {
            FileOpen::Opened(handle) => handle,
            _ => panic!("expected an existing file handle"),
        }
    }

    fn file(hle: &mut Hle, handle: u32) -> &mut FileHandle {
        match hle.handle_mut(handle) {
            Some(Handle::File(file)) => file,
            _ => panic!("expected a file handle"),
        }
    }

    fn pending(action: VfsResult<VfsAction>) -> u32 {
        match action {
            Ok(VfsAction::Pending(id)) => id,
            _ => panic!("expected deferred storage"),
        }
    }

    #[test]
    fn concurrent_replies_keep_file_identity_and_reserve_namespace_changes() {
        let mut hle = Hle::new();
        hle.add_async_virtual_file(FILE, 8, true);
        hle.add_async_virtual_file(TARGET, 8, true);
        hle.enable_async_vfs_writes();
        let first = open(&mut hle, FILE, 0x8000_0000);
        let second = open(&mut hle, TARGET, 0x8000_0000);
        let a = hle.begin_vfs_read(first, &FILE.to_ascii_lowercase(), 0, 4);
        let b = hle.begin_vfs_read(second, &TARGET.to_ascii_lowercase(), 0, 4);
        assert_eq!(hle.pending_vfs_request_id(), a);
        assert!(!hle.start_vfs_request(b));
        assert!(hle.start_vfs_request(a));
        assert_eq!(hle.pending_vfs_request_id(), b);
        assert!(hle.start_vfs_request(b));
        assert_eq!(hle.pending_vfs_request_id(), 0);
        assert!(hle.has_inflight_vfs_requests());
        assert!(hle.complete_vfs_request(b, 112, 2, vec![3, 4]));
        let completion = hle.take_completed_vfs_request(b).unwrap();
        assert_eq!((completion.status, completion.transferred), (112, 2));
        assert_eq!(file(&mut hle, second).pos, 2);
        assert_eq!(file(&mut hle, first).pos, 0);
        hle.close_handle(first);
        let replacement = open(&mut hle, FILE, 0x8000_0000);
        assert_eq!(first, replacement, "exercise actual numeric handle reuse");
        assert!(hle.complete_vfs_request(a, 0, 4, vec![1; 4]));
        hle.take_completed_vfs_request(a).unwrap();
        assert_eq!(file(&mut hle, replacement).pos, 0);
        assert!(!hle.complete_vfs_request(a, 0, 4, vec![1; 4]));
        hle.close_handle(replacement); hle.close_handle(second);
        let rename = pending(hle.rename_file_path(FILE, Some(TARGET), 1));
        assert!(matches!(hle.open_file_handle(FILE, 0x8000_0000, 3), FileOpen::Failed(32)));
        assert_eq!(hle.delete_file_path(TARGET), Err(32));
        assert!(hle.complete_vfs_request(rename, 5, 0, vec![]));
        hle.take_completed_vfs_request(rename).unwrap();
        assert!(matches!(hle.open_file_handle(FILE, 0x8000_0000, 3), FileOpen::Opened(_)));
    }

    #[test]
    fn async_open_handles_reject_namespace_changes_without_losing_the_file() {
        let mut hle = Hle::new();
        hle.add_async_virtual_file(FILE, 8, false);
        hle.add_async_virtual_file(TARGET, 11, false);
        hle.enable_async_vfs_writes();
        let handle = open(&mut hle, FILE, 0x8000_0000);
        assert_eq!(hle.delete_file_path(FILE), Err(32));
        assert_eq!(hle.rename_file_path(FILE, Some(TARGET), 1), Err(32));
        assert_eq!(hle.rename_file_path(TARGET, Some(FILE), 1), Err(32));
        assert_eq!(hle.pending_vfs_request_id(), 0);
        assert_eq!(hle.vfs.metadata(FILE).unwrap().size, 8);
        assert_eq!(hle.vfs.metadata(TARGET).unwrap().size, 11);
        let FileReadResult::Pending { key, offset, len } = file(&mut hle, handle).read(&mut [0; 2])
        else {
            panic!("open handle must remain readable");
        };
        let id = hle.begin_vfs_read(handle, &key, offset, len);
        assert!(hle.complete_vfs_request(id, 0, 2, b"ok".to_vec()));
        assert_eq!(hle.take_completed_vfs_request(id).unwrap().data, b"ok");
        assert!(hle.close_handle(handle));
        let id = pending(hle.rename_file_path(FILE, Some(TARGET), 1));
        assert!(hle.complete_vfs_request(id, 0, 0, vec![]));
        hle.take_completed_vfs_request(id).unwrap();
        assert_eq!(hle.vfs.metadata(FILE), Err(2));
        assert_eq!(hle.vfs.metadata(TARGET).unwrap().size, 8);
    }

    #[test]
    fn async_namespace_is_committed_only_after_storage_success() {
        let mut hle = Hle::new();
        hle.add_async_virtual_file(FILE, 8, false);
        hle.add_async_virtual_file(TARGET, 11, false);
        hle.enable_async_vfs_writes();
        let id = pending(hle.vfs.rename_file(FILE, Some(TARGET), 1));
        assert_eq!(hle.vfs.metadata(FILE).unwrap().size, 8);
        assert_eq!(hle.vfs.metadata(TARGET).unwrap().size, 11);
        assert_eq!(hle.pending_vfs_request_target(), b"c:\\data\\target.bin");
        assert!(!hle.complete_vfs_request(id + 1, 0, 0, vec![]));
        assert!(!hle.complete_vfs_request(id, 0, 1, vec![]));
        assert_eq!(hle.pending_vfs_request_id(), id);
        assert!(hle.complete_vfs_request(id, 5, 0, vec![]));
        assert_eq!(hle.take_completed_vfs_request(id).unwrap().status, 5);
        assert_eq!(hle.vfs.metadata(FILE).unwrap().size, 8);
        assert_eq!(hle.vfs.metadata(TARGET).unwrap().size, 11);
        let retry = pending(hle.vfs.rename_file(FILE, Some(TARGET), 1));
        assert!(!hle.complete_vfs_request(id, 0, 0, vec![]));
        assert!(hle.complete_vfs_request(retry, 0, 0, vec![]));
        assert!(!hle.complete_vfs_request(retry, 0, 0, vec![]));
        hle.take_completed_vfs_request(retry).unwrap();
        assert_eq!(hle.vfs.metadata(FILE), Err(2));
        assert_eq!(hle.vfs.metadata(TARGET).unwrap().size, 8);
        let id = pending(hle.vfs.delete_file(TARGET));
        assert!(hle.vfs.metadata(TARGET).is_ok());
        assert!(hle.complete_vfs_request(id, 0, 0, vec![]));
        assert_eq!(hle.vfs.metadata(TARGET), Err(2));
    }

    #[test]
    fn async_create_truncate_and_empty_directory_wait_for_acknowledgement() {
        let mut hle = Hle::new();
        hle.enable_async_vfs_writes();
        let id = pending(hle.vfs.create_directory("C:\\Data"));
        assert_eq!(hle.vfs.directory("C:\\Data"), Err(3));
        assert!(hle.complete_vfs_request(id, 0, 0, vec![]));
        assert_eq!(hle.vfs.directory("C:\\Data"), Ok(()));
        let id = match hle.open_file_handle(FILE, 0xc000_0000, 4) {
            FileOpen::Pending(id) => id,
            _ => panic!("create must await storage"),
        };
        assert_eq!(hle.vfs.metadata(FILE), Err(2));
        assert!(hle.complete_vfs_request(id, 112, 0, vec![]));
        assert_eq!(hle.vfs.metadata(FILE), Err(2));
        assert_eq!(hle.take_completed_vfs_request(id).unwrap().status, 112);
        let id = match hle.open_file_handle(FILE, 0xc000_0000, 4) {
            FileOpen::Pending(id) => id,
            _ => panic!("create must await storage"),
        };
        assert!(hle.complete_vfs_request(id, 0, 0, vec![]));
        let completion = hle.take_completed_vfs_request(id).unwrap();
        assert_eq!(completion.success_error, Some(0));
        assert_eq!(file(&mut hle, completion.value).size(), 0);
        hle.add_async_virtual_file(TARGET, 20, false);
        let other = open(&mut hle, TARGET, 0x8000_0000);
        let id = match hle.open_file_handle(TARGET, 0x4000_0000, 2) {
            FileOpen::Pending(id) => id,
            _ => panic!("truncate must await storage"),
        };
        assert_eq!(file(&mut hle, other).size(), 20);
        assert!(hle.complete_vfs_request(id, 5, 0, vec![]));
        hle.take_completed_vfs_request(id).unwrap();
        assert_eq!(file(&mut hle, other).size(), 20);
        let id = match hle.open_file_handle(TARGET, 0x4000_0000, 2) {
            FileOpen::Pending(id) => id,
            _ => panic!("truncate must await storage"),
        };
        assert!(hle.complete_vfs_request(id, 0, 0, vec![]));
        let completion = hle.take_completed_vfs_request(id).unwrap();
        assert_eq!(completion.success_error, Some(183));
        assert_eq!(file(&mut hle, other).size(), 0);
    }

    #[test]
    fn async_short_failed_and_malformed_io_preserve_actual_position_and_size() {
        let mut hle = Hle::new();
        hle.add_async_virtual_file(FILE, 4, true);
        let handle = open(&mut hle, FILE, 0xc000_0000);
        let (key, offset, len) = match file(&mut hle, handle).read(&mut [0; 4]) {
            FileReadResult::Pending { key, offset, len } => (key, offset, len),
            _ => panic!("expected an async read"),
        };
        assert_eq!(file(&mut hle, handle).pos, 0);
        let id = hle.begin_vfs_read(handle, &key, offset, len);
        assert!(!hle.complete_vfs_request(id, 0, 3, vec![1, 2]));
        assert!(!hle.complete_vfs_request(id, 0, 5, vec![0; 5]));
        assert!(hle.complete_vfs_request(id, 0, 2, vec![1, 2]));
        hle.take_completed_vfs_request(id).unwrap();
        assert_eq!(file(&mut hle, handle).pos, 2);
        let id = hle.begin_vfs_write(handle, &key, 2, vec![3; 6]);
        assert_eq!(file(&mut hle, handle).size(), 4);
        assert!(!hle.complete_vfs_request(id, 0, 2, vec![1]));
        assert!(hle.complete_vfs_request(id, 5, 0, vec![]));
        hle.take_completed_vfs_request(id).unwrap();
        assert_eq!(file(&mut hle, handle).pos, 2);
        assert_eq!(file(&mut hle, handle).size(), 4);
        file(&mut hle, handle).seek(10, 0).unwrap();
        let id = hle.begin_vfs_write(handle, &key, 10, vec![3; 6]);
        assert!(hle.complete_vfs_request(id, 112, 2, vec![]));
        hle.take_completed_vfs_request(id).unwrap();
        assert_eq!(file(&mut hle, handle).pos, 12);
        assert_eq!(hle.vfs.metadata(FILE).unwrap().size, 12);
        assert!(!hle.complete_vfs_request(id, 0, 6, vec![]));
    }

    #[test]
    fn disabled_async_writes_fail_without_a_storage_request() {
        let mut hle = Hle::new();
        hle.add_async_virtual_file(FILE, 8, false);
        assert!(matches!(
            hle.open_file_handle(FILE, 0x4000_0000, 3),
            FileOpen::Failed(5)
        ));
        assert_eq!(hle.vfs.delete_file(FILE), Err(5));
        assert_eq!(hle.vfs.create_directory("C:\\Empty"), Err(5));
        assert_eq!(hle.pending_vfs_request_id(), 0);
        assert_eq!(hle.vfs.metadata(FILE).unwrap().size, 8);
    }

    #[test]
    fn native_and_memory_open_handles_keep_their_bytes_after_replace_and_delete() {
        for memory in [false, true] {
            let root = std::env::temp_dir()
                .join(format!("wemu-vfs-handles-{}-{memory}", std::process::id()));
            let mut hle = Hle::new();
            if memory {
                hle.add_virtual_file(FILE, b"source");
                hle.add_virtual_file(TARGET, b"target");
            } else {
                fs::create_dir_all(root.join("Data")).unwrap();
                fs::write(root.join("Data/File.bin"), b"source").unwrap();
                fs::write(root.join("Data/Target.bin"), b"target").unwrap();
                hle.set_drive_mount('C', root.clone());
            }
            let source = open(&mut hle, FILE, 0x8000_0000);
            let target = open(&mut hle, TARGET, 0x8000_0000);
            assert_eq!(
                hle.rename_file_path(FILE, Some(TARGET), 1),
                Ok(VfsAction::Complete)
            );
            assert_eq!(hle.delete_file_path(TARGET), Ok(VfsAction::Complete));
            for (handle, expected) in [(source, b"source"), (target, b"target")] {
                let mut bytes = [0; 6];
                assert_eq!(file(&mut hle, handle).read_sync(&mut bytes).unwrap(), 6);
                assert_eq!(&bytes, expected);
                assert!(hle.close_handle(handle));
            }
            assert_eq!(hle.vfs.metadata(FILE), Err(2));
            assert_eq!(hle.vfs.metadata(TARGET), Err(2));
            if !memory {
                fs::remove_dir_all(root).unwrap();
            }
        }
    }

    #[test]
    fn native_scratch_overlay_never_resurrects_or_modifies_flattened_media() {
        let root = std::env::temp_dir().join(format!("wemu-vfs-scratch-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("Media.bin"), b"original").unwrap();
        let mut hle = Hle::new();
        hle.set_drive_mount('C', root.clone());
        let source = "C:\\Data\\Media.bin";
        let target = "C:\\Data\\Renamed.bin";
        let handle = open(&mut hle, source, 0xc000_0000);
        assert_eq!(file(&mut hle, handle).write_sync(b"NEW").unwrap(), 3);
        hle.close_handle(handle);
        assert_eq!(fs::read(root.join("Media.bin")).unwrap(), b"original");
        let entries = hle.vfs.find_entries("C:\\Data\\*").unwrap().entries;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Media.bin");
        assert_eq!(
            hle.vfs.rename_file(source, Some(target), 0),
            Ok(VfsAction::Complete)
        );
        assert_eq!(hle.vfs.metadata(source), Err(2));
        assert_eq!(hle.virtual_file_bytes(target).unwrap(), b"NEWginal");
        assert_eq!(hle.vfs.delete_file(target), Ok(VfsAction::Complete));
        assert_eq!(
            hle.vfs.remove_directory("C:\\Data"),
            Ok(VfsAction::Complete)
        );
        assert_eq!(hle.vfs.metadata("C:\\Data"), Err(2));
        assert_eq!(
            hle.vfs.create_directory("C:\\Data"),
            Ok(VfsAction::Complete)
        );
        assert!(matches!(
            hle.open_file_handle(source, 0x4000_0000, 1),
            FileOpen::Opened(_)
        ));
        assert_eq!(hle.virtual_file_bytes(source).unwrap(), b"");
        assert_eq!(fs::read(root.join("Media.bin")).unwrap(), b"original");
        fs::remove_dir_all(root).unwrap();
    }
}

impl Hle {
    pub fn set_drive_mount(&mut self, drive: char, path: PathBuf) {
        if let Some(idx) = drive_index(drive) {
            self.vfs.drive_table.set_mount(idx, path);
        }
    }

    pub fn set_drive_device(&mut self, drive: char, device: &str) {
        if let Some(idx) = drive_index(drive) {
            self.vfs
                .drive_table
                .set_device(idx, DriveDevice::from_app_db(device));
        }
    }

    pub fn set_virtual_drive_alias(&mut self, drive: char, target: &str, device: &str) {
        let Some(idx) = drive_index(drive) else {
            return;
        };
        let mut key = self.guest_path_key_no_alias(target);
        while key.ends_with('\\') && key.len() > 3 {
            key.pop();
        }
        self.vfs
            .drive_table
            .set_alias(idx, key, DriveDevice::from_app_db(device));
    }

    pub fn drive_is_mounted(&self, drive: char) -> bool {
        drive_index(drive).is_some_and(|idx| self.drive_mounted_at(idx))
    }

    fn drive_mounted_at(&self, idx: usize) -> bool {
        self.vfs.drive_table.mounted_at(idx)
    }

    fn drive_device_at(&self, idx: usize) -> DriveDevice {
        self.vfs.drive_table.device_at(idx)
    }

    fn drive_type(&self, drive: char) -> Option<u32> {
        let idx = drive_index(drive)?;
        self.drive_mounted_at(idx).then(|| {
            self.drive_device_at(idx)
                .win32_drive_type((b'A' + idx as u8) as char)
        })
    }

    fn drive_volume_name(&self, drive: char) -> &'static str {
        drive_index(drive)
            .map(|idx| self.drive_device_at(idx).volume_name())
            .unwrap_or("WEMU")
    }

    pub fn find_virtual_named_directory_near(
        &self,
        guest_path: &str,
        name: &str,
    ) -> Option<String> {
        let name = name.to_ascii_lowercase();
        let mut dir = parent_guest_key(&self.guest_path_key_no_alias(guest_path))?;
        loop {
            let candidate = join_guest_key(&dir, &name);
            if self.virtual_directory_exists_key(&candidate) {
                return Some(candidate);
            }
            let Some(parent) = parent_guest_key(&dir) else {
                break;
            };
            if parent == dir {
                break;
            }
            dir = parent;
        }
        None
    }

    pub fn set_cwd(&mut self, drive: char, path: String) {
        self.vfs.cwd_drive = drive.to_ascii_uppercase();
        self.vfs.cwd_path = if path.is_empty() {
            "\\".to_string()
        } else {
            path
        };
        if let Some(idx) = drive_index(drive) {
            self.vfs.cwd_by_drive[idx] = self.vfs.cwd_path.clone();
        }
    }

    fn set_current_directory(&mut self, raw: &str) -> VfsResult<()> {
        // An absent final component retains ERROR_FILE_NOT_FOUND; only a
        // missing parent is ERROR_PATH_NOT_FOUND for this API.
        if self.vfs.metadata(raw)?.attrs & 0x10 == 0 {
            return Err(267);
        }
        let resolved = self.vfs.resolve(raw);
        let display = resolved.display_path();
        // Win32 has one process cwd. Changing it does not rewrite the other
        // drives' inherited directory state (the DOS =X: environment entries).
        self.vfs.cwd_drive = resolved.drive();
        self.vfs.cwd_path = display[2..].to_string();
        Ok(())
    }

    fn cwd_drive(&self) -> char {
        self.vfs.cwd_drive
    }

    fn cwd_path(&self) -> &str {
        &self.vfs.cwd_path
    }

    fn cwd_display(&self) -> String {
        format!("{}:{}", self.cwd_drive(), self.cwd_path())
    }

    fn full_guest_path(&self, raw: &str) -> String {
        self.vfs.resolve(raw).display_path()
    }

    pub fn host_path_for_guest(&self, raw: &str) -> Result<PathBuf> {
        self.translate_raw_path(raw)
    }

    pub fn vfs_key_for_guest(&self, raw: &str) -> String {
        self.guest_path_key(raw)
    }

    pub fn enable_virtual_fs(&mut self) {
        self.vfs.enable();
    }

    pub fn add_virtual_file(&mut self, guest_path: &str, bytes: &[u8]) {
        self.add_virtual_file_owned(guest_path, bytes.to_vec());
    }

    pub fn add_virtual_file_owned(&mut self, guest_path: &str, bytes: Vec<u8>) {
        self.vfs.enable();
        let key = self.guest_path_key_no_alias(guest_path);
        self.mark_virtual_drive_present_for_key(&key);
        let key = self.apply_virtual_drive_alias(key);
        let display = self.full_guest_path(guest_path);
        self.vfs
            .register_node(self.vfs.alias_display_path(&key, &display), 0x80);
        self.vfs.insert_file(key, bytes);
    }

    pub fn add_async_virtual_file(&mut self, guest_path: &str, size: u64, writable: bool) {
        self.vfs.enable();
        let key = self.guest_path_key_no_alias(guest_path);
        self.mark_virtual_drive_present_for_key(&key);
        let key = self.apply_virtual_drive_alias(key);
        let display = self.full_guest_path(guest_path);
        self.vfs
            .register_node(self.vfs.alias_display_path(&key, &display), 0x80);
        self.vfs.insert_async_file(key, size, writable);
    }

    pub fn enable_async_vfs_writes(&mut self) {
        self.vfs.enable_async_writes();
    }

    /// Bootstrap storage metadata without issuing guest mutations back to the host.
    pub fn add_virtual_metadata(&mut self, path: &str, attrs: u32) -> bool {
        self.vfs.enable();
        let key = self.guest_path_key(path);
        if attrs & 0x10 == 0 && self.vfs.metadata_key(&key).is_none() {
            return false;
        }
        self.mark_virtual_drive_present_for_key(&key);
        let display = self
            .vfs
            .alias_display_path(&key, &self.full_guest_path(path));
        self.vfs.register_node(display, attrs);
        true
    }

    pub fn pending_vfs_request_id(&self) -> u32 {
        self.vfs.pending_request_id()
    }

    /// The frontend has copied this request and started service. Other ready
    /// guest threads can now run while its completion remains outstanding.
    pub fn start_vfs_request(&mut self, request_id: u32) -> bool {
        self.vfs.start_request(request_id)
    }

    pub(crate) fn has_inflight_vfs_requests(&self) -> bool {
        !self.vfs.pending_requests.is_empty()
    }

    pub fn pending_vfs_request_kind(&self) -> u32 {
        self.vfs.pending_request_kind()
    }

    pub fn pending_vfs_request_path(&self) -> &[u8] {
        self.vfs.pending_request_path()
    }

    pub fn pending_vfs_request_offset(&self) -> u64 {
        self.vfs.pending_request_offset()
    }

    pub fn pending_vfs_request_len(&self) -> u32 {
        self.vfs.pending_request_len()
    }

    pub fn pending_vfs_request_data(&self) -> &[u8] {
        self.vfs.pending_request_data()
    }

    pub fn pending_vfs_request_target(&self) -> &[u8] {
        self.vfs.pending_target()
    }
    pub fn pending_vfs_request_display(&self) -> &[u8] {
        self.vfs.pending_display()
    }
    pub fn pending_vfs_request_attrs(&self) -> u32 {
        self.vfs.pending_attrs()
    }

    pub fn complete_vfs_request(
        &mut self,
        request_id: u32,
        status: u32,
        transferred: u32,
        data: Vec<u8>,
    ) -> bool {
        self.vfs
            .complete_request(request_id, status, transferred, data)
    }

    #[cfg(test)]
    pub(crate) fn push_completed_vfs_request_for_test(
        &mut self,
        request_id: u32,
        status: u32,
        transferred: u32,
        data: Vec<u8>,
    ) {
        self.vfs.completed_requests.push(CompletedVfsRequest {
            id: request_id,
            status,
            transferred,
            data,
            value: 1,
            success_error: None,
            opened: None,
            idle: None,
            io: None,
        });
    }

    fn open_file_handle(&mut self, raw: &str, access: u32, creation: u32) -> FileOpen {
        self.open_file_handle_with_flags(raw, access, creation, 0x80)
    }

    fn open_file_handle_with_flags(
        &mut self,
        raw: &str,
        access: u32,
        creation: u32,
        flags: u32,
    ) -> FileOpen {
        match self.vfs.open_file(raw, access, creation, flags) {
            Ok(VfsOpen::Ready(file, error)) => {
                if let Some(error) = error {
                    self.last_error = error;
                }
                FileOpen::Opened(self.alloc_handle(Handle::File(file)))
            }
            Ok(VfsOpen::Pending(id)) => FileOpen::Pending(id),
            Err(error) => FileOpen::Failed(error),
        }
    }

    // Async storage addresses files by name and has no delete-pending object
    // identity. Refuse open-file namespace changes before issuing any mutation.
    fn check_async_namespace_handles(&self, raw: &str) -> VfsResult<()> {
        let key = self.vfs.key(raw);
        if self.handles.iter().flatten().any(|handle| {
            matches!(handle, Handle::File(file)
                if file.key == key && matches!(file.backend, FileBackend::Async))
        }) {
            return Err(32); // ERROR_SHARING_VIOLATION
        }
        Ok(())
    }

    fn delete_file_path(&mut self, raw: &str) -> VfsResult<VfsAction> {
        self.check_async_namespace_handles(raw)?;
        self.vfs.delete_file(raw)
    }

    fn rename_file_path(
        &mut self,
        from: &str,
        to: Option<&str>,
        flags: u32,
    ) -> VfsResult<VfsAction> {
        self.check_async_namespace_handles(from)?;
        if let Some(to) = to {
            self.check_async_namespace_handles(to)?;
        }
        self.vfs.rename_file(from, to, flags)
    }

    fn set_file_end(&mut self, handle: u32) -> VfsResult<VfsAction> {
        let (key, pos, asynchronous) = match self.handle_mut(handle) {
            Some(Handle::File(file)) if file.writable => {
                if !matches!(file.backend, FileBackend::Async) {
                    file.set_end()
                        .map_err(|err| vfs_io_error(&err, Path::new(&file.key)))?;
                }
                (
                    file.key.clone(),
                    file.pos,
                    matches!(file.backend, FileBackend::Async),
                )
            }
            Some(Handle::File(_)) => return Err(5),
            _ => return Err(6),
        };
        if asynchronous {
            let action = self.vfs.queue_mutation(
                key,
                VfsMutation::ResizeFile {
                    size: pos,
                    open: None,
                },
            )?;
            if let VfsAction::Pending(id) = action { self.bind_file_request(handle, id); }
            Ok(action)
        } else {
            if let Some(node) = self.vfs.nodes.get_mut(&key) {
                node.attrs = (node.attrs & !0x80) | 0x20;
            }
            Ok(VfsAction::Complete)
        }
    }

    fn note_file_write(&mut self, handle: u32) {
        let key = match self.handle_mut(handle) {
            Some(Handle::File(file)) => file.key.clone(),
            _ => return,
        };
        if let Some(node) = self.vfs.nodes.get_mut(&key) {
            node.attrs = (node.attrs & !0x80) | 0x20;
        } else {
            self.vfs.nodes.insert(
                key.clone(),
                VfsNode {
                    display_path: key,
                    attrs: 0x20,
                },
            );
        }
    }

    fn begin_vfs_read(&mut self, handle: u32, key: &str, offset: u64, len: u32) -> u32 {
        let id = self.vfs.begin_read(handle, key, offset, len);
        self.bind_file_request(handle, id);
        id
    }

    fn begin_vfs_write(&mut self, handle: u32, key: &str, offset: u64, data: Vec<u8>) -> u32 {
        let id = self.vfs.begin_write(handle, key, offset, data);
        self.bind_file_request(handle, id);
        id
    }

    fn bind_file_request(&mut self, handle: u32, id: u32) {
        let Some(Handle::File(file)) = self.handle_mut(handle) else { panic!("queued file request has no file object"); };
        let serial = file.serial;
        let idle = file.idle.clone();
        if let ObjectKind::Event { signaled, .. } = &mut idle.borrow_mut().kind { *signaled = false; }
        let request = self.vfs.pending_requests.get_mut(&id).expect("queued request exists");
        request.file_handle = handle;
        request.file_serial = serial;
        request.file_idle = Some(idle);
    }

    pub(crate) fn has_completed_vfs_request(&self, request_id: u32) -> bool {
        self.vfs.has_completed_request(request_id)
    }

    pub(crate) fn completed_vfs_request_ids(&self) -> Vec<u32> {
        self.vfs.completed_requests.iter().map(|request| request.id).collect()
    }

    pub(crate) fn cancel_vfs_request(&mut self, request_id: u32) -> Option<ObjectRef> {
        let idle = self.vfs.pending_requests.remove(&request_id).and_then(|request| request.file_idle)
            .or_else(|| self.vfs.take_completed_request(request_id).and_then(|request| request.idle));
        self.vfs.queued_requests.retain(|&id| id != request_id);
        if let Some(object) = &idle {
            if let ObjectKind::Event { signaled, .. } = &mut object.borrow_mut().kind { *signaled = true; }
        }
        idle
    }

    pub(crate) fn take_completed_vfs_request(
        &mut self,
        request_id: u32,
    ) -> Option<CompletedVfsRequest> {
        let mut completion = self.vfs.take_completed_request(request_id)?;
        if let Some(file) = completion.opened.take() {
            completion.value = self.alloc_handle(Handle::File(file));
        }
        if let Some(io) = completion.io.as_ref() {
            if let Some(Handle::File(file)) = self.handle_mut(io.handle) {
                if file.serial == io.serial {
                    assert_eq!(file.key, io.key, "VFS file identity preserves its key");
                    if completion.transferred != 0 {
                        file.pos = io.offset + completion.transferred as u64;
                    }
                    if io.write {
                        file.size = file.size.max(file.pos);
                    }
                }
            }
        }
        // Sizes belong to the file; positions belong to individual handles.
        for handle in self.handles.iter_mut().flatten() {
            if let Handle::File(file) = handle {
                if matches!(file.backend, FileBackend::Async) {
                    if let Some(entry) = self.vfs.async_entries.get(&file.key) {
                        file.size = entry.size;
                    }
                }
            }
        }
        if let Some(idle) = &completion.idle {
            if let ObjectKind::Event { signaled, .. } = &mut idle.borrow_mut().kind { *signaled = true; }
        }
        Some(completion)
    }

    fn guest_path_key(&self, raw: &str) -> String {
        self.apply_virtual_drive_alias(self.guest_path_key_no_alias(raw))
    }

    fn guest_path_key_no_alias(&self, raw: &str) -> String {
        self.vfs.resolve(raw).key()
    }

    fn apply_virtual_drive_alias(&self, key: String) -> String {
        self.vfs.apply_alias(key)
    }

    fn mark_virtual_drive_present_for_key(&mut self, key: &str) {
        if key.len() >= 2 && key.as_bytes()[1] == b':' {
            if let Some(idx) = drive_index(key.as_bytes()[0] as char) {
                self.vfs.drive_table.mark_virtual_present(idx);
            }
        }
    }

    fn virtual_directory_exists_key(&self, key: &str) -> bool {
        self.vfs.directory_exists_key(key)
    }

    fn translate_raw_path(&self, raw: &str) -> Result<PathBuf> {
        self.vfs.host_path(raw).map_err(|error| {
            Error::Hle(format!(
                "cannot resolve guest path {raw:?}: Win32 error {error}"
            ))
        })
    }
}

fn drive_index(drive: char) -> Option<usize> {
    let drive = drive.to_ascii_uppercase();
    drive
        .is_ascii_alphabetic()
        .then(|| drive as usize - 'A' as usize)
}

fn access_reads(access: u32) -> bool {
    access & (0x8000_0000 | 0x1000_0000 | 1) != 0
}
fn access_writes(access: u32) -> bool {
    access & (0x4000_0000 | 0x1000_0000 | 2 | 4) != 0
}
fn file_with_access(mut file: FileHandle, access: u32) -> FileHandle {
    file.readable = access_reads(access);
    file.writable = access_writes(access);
    file
}

/// Translate host failures at the VFS boundary; HLE wrappers never infer errno.
fn vfs_io_error(error: &std::io::Error, path: &Path) -> u32 {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::NotFound => {
            if path.parent().is_some_and(Path::is_dir) {
                2
            } else {
                3
            }
        }
        ErrorKind::PermissionDenied | ErrorKind::IsADirectory => 5,
        ErrorKind::AlreadyExists => 183,
        ErrorKind::DirectoryNotEmpty => 145,
        ErrorKind::NotADirectory => 3,
        ErrorKind::InvalidInput => 87,
        ErrorKind::OutOfMemory => 8,
        ErrorKind::StorageFull => 112,
        _ => 31,
    }
}

fn parent_guest_key(key: &str) -> Option<String> {
    let trimmed = key.trim_end_matches('\\');
    if trimmed.len() <= 3 {
        return None;
    }
    let index = trimmed.rfind('\\')?;
    if index <= 2 {
        Some(trimmed[..3].to_string())
    } else {
        Some(trimmed[..index].to_string())
    }
}

fn join_guest_key(base: &str, child: &str) -> String {
    if base.ends_with('\\') {
        format!("{base}{child}")
    } else {
        format!("{base}\\{child}")
    }
}

fn push_virtual_find_entry(
    entries: &mut Vec<FindEntry>,
    dir_prefix: &str,
    key: &str,
    file_attrs: u32,
    file_size: u64,
) {
    let Some(rest) = key.strip_prefix(dir_prefix) else {
        return;
    };
    if rest.is_empty() {
        return;
    }
    let (name, attrs, size) = match rest.split_once('\\') {
        Some((name, _)) if !name.is_empty() => (name, 0x10, 0),
        Some(_) => return,
        None => (rest, file_attrs, file_size),
    };
    push_find_entry_unique(
        entries,
        FindEntry {
            name: name.to_string(),
            attrs,
            size,
        },
    );
}

fn push_unique_path(out: &mut Vec<PathBuf>, path: PathBuf) {
    if !out.iter().any(|old| old == &path) {
        out.push(path);
    }
}

fn flattened_data_path(raw_name: &str, path: &Path) -> Option<PathBuf> {
    let raw = raw_name.replace('/', "\\");
    let rest = if raw.len() >= 2 && raw.as_bytes()[1] == b':' {
        &raw[2..]
    } else {
        raw.as_str()
    };
    let parts: Vec<&str> = rest
        .trim_start_matches('\\')
        .split('\\')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.len() < 2 || !parts[0].eq_ignore_ascii_case("data") {
        return None;
    }
    let mut base = path.to_path_buf();
    for _ in 0..parts.len() {
        base.pop();
    }
    for part in &parts[1..] {
        base.push(part);
    }
    Some(base)
}

fn flattened_legacy_root_path(raw_name: &str, path: &Path) -> Option<PathBuf> {
    let raw = raw_name.replace('/', "\\");
    let rest = if raw.len() >= 2 && raw.as_bytes()[1] == b':' {
        &raw[2..]
    } else {
        raw.as_str()
    };
    let parts: Vec<&str> = rest
        .trim_start_matches('\\')
        .split('\\')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.len() < 2 {
        return None;
    }
    let mut base = path.to_path_buf();
    for _ in 0..parts.len() {
        base.pop();
    }
    base.push(parts.last()?);
    Some(base)
}

#[cfg(target_os = "none")]
fn case_insensitive_existing_path(path: &Path) -> Option<PathBuf> {
    path.exists().then(|| path.to_path_buf())
}

#[cfg(not(target_os = "none"))]
fn case_insensitive_existing_path(path: &Path) -> Option<PathBuf> {
    use std::path::Component;

    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_)
            | Component::RootDir
            | Component::CurDir
            | Component::ParentDir => {
                current.push(component.as_os_str());
            }
            Component::Normal(part) => {
                let dir = if current.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    current.as_path()
                };
                let wanted = part.to_string_lossy();
                let found = fs::read_dir(dir).ok()?.find_map(|entry| {
                    let entry = entry.ok()?;
                    let name = entry.file_name();
                    name.to_string_lossy()
                        .eq_ignore_ascii_case(&wanted)
                        .then_some(name)
                })?;
                current.push(found);
            }
        }
    }
    current.exists().then_some(current)
}

fn split_find_pattern(raw: &str) -> (String, String) {
    let raw = raw.replace('/', "\\");
    let (dir, pattern) = match raw.rfind('\\') {
        Some(0) => ("\\".to_string(), raw[1..].to_string()),
        Some(2) if raw.as_bytes()[1] == b':' => (raw[..3].to_string(), raw[3..].to_string()),
        Some(pos) => (raw[..pos].to_string(), raw[pos + 1..].to_string()),
        None => (".".to_string(), raw),
    };
    let pattern = if pattern.is_empty() || pattern == "*.*" {
        "*".to_string()
    } else {
        pattern
    };
    (dir, pattern)
}

fn host_file_candidates(raw_name: &str, path: &Path, wants_write: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(path) = case_insensitive_existing_path(path) {
        push_unique_path(&mut out, path);
    } else {
        let path = match (
            path.parent().and_then(case_insensitive_existing_path),
            path.file_name(),
        ) {
            (Some(parent), Some(name)) => parent.join(name),
            _ => path.to_path_buf(),
        };
        push_unique_path(&mut out, path);
    }
    if !wants_write {
        if let Some(flat) = flattened_data_path(raw_name, path) {
            push_unique_path(&mut out, flat.clone());
            if let Some(path) = case_insensitive_existing_path(&flat) {
                push_unique_path(&mut out, path);
            }
        }
        if let Some(flat) = flattened_legacy_root_path(raw_name, path) {
            push_unique_path(&mut out, flat.clone());
            if let Some(path) = case_insensitive_existing_path(&flat) {
                push_unique_path(&mut out, path);
            }
        }
    }
    out
}

fn push_find_entry_unique(entries: &mut Vec<FindEntry>, entry: FindEntry) {
    if entries
        .iter()
        .any(|old| old.name.eq_ignore_ascii_case(&entry.name))
    {
        return;
    }
    entries.push(entry);
}
