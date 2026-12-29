use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::{
    AddJobOutcome, NewJob, SchedulerData, SchedulerError, DEFAULT_STORE_LOCK_TIMEOUT,
    MAX_SCHEDULER_FILE_BYTES, OWNER_LOCK_SUFFIX, SCHEDULER_SCHEMA_VERSION, STORE_LOCK_SUFFIX,
};

pub fn scheduler_store_lock_path(path: &Path) -> PathBuf {
    with_file_suffix(path, STORE_LOCK_SUFFIX)
}

pub fn scheduler_owner_lock_path(path: &Path) -> PathBuf {
    with_file_suffix(path, OWNER_LOCK_SUFFIX)
}

fn with_file_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

fn store_parent(path: &Path) -> Option<&Path> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => Some(parent),
        _ => None,
    }
}

fn create_parent(path: &Path) -> Result<(), SchedulerError> {
    if let Some(parent) = store_parent(path) {
        fs::create_dir_all(parent).map_err(|error| SchedulerError::StoreIo {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
    }
    Ok(())
}

#[derive(Debug)]
struct FileLock {
    file: File,
    path: PathBuf,
}

impl FileLock {
    fn acquire(path: &Path, timeout: Duration) -> Result<Self, SchedulerError> {
        let path_label = path.display().to_string();
        create_parent(path)?;
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|error| SchedulerError::StoreIo {
                path: path_label.clone(),
                message: error.to_string(),
            })?;
        let started = Instant::now();
        loop {
            let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if result == 0 {
                return Ok(Self {
                    file,
                    path: path.to_path_buf(),
                });
            }
            let error = std::io::Error::last_os_error();
            let would_block = error.kind() == ErrorKind::WouldBlock
                || error.raw_os_error() == Some(libc::EWOULDBLOCK)
                || error.raw_os_error() == Some(libc::EAGAIN);
            if !would_block {
                return Err(SchedulerError::StoreIo {
                    path: path_label,
                    message: error.to_string(),
                });
            }
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                return Err(SchedulerError::LockTimeout { path: path_label });
            }
            let remaining = timeout - elapsed;
            thread::sleep(Duration::from_millis(2).min(remaining));
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[derive(Debug)]
pub struct SchedulerOwnerLock {
    lock: FileLock,
}

impl SchedulerOwnerLock {
    pub fn acquire(store_path: &Path) -> Result<Self, SchedulerError> {
        let lock_path = scheduler_owner_lock_path(store_path);
        match FileLock::acquire(&lock_path, Duration::ZERO) {
            Ok(lock) => Ok(Self { lock }),
            Err(SchedulerError::LockTimeout { path }) => {
                Err(SchedulerError::OwnerLockBusy { path })
            }
            Err(error) => Err(error),
        }
    }

    pub fn path(&self) -> &Path {
        self.lock.path()
    }
}

#[derive(Debug)]
struct StoreWake {
    generation: Mutex<u64>,
    condvar: Condvar,
}

impl StoreWake {
    fn new() -> Self {
        Self {
            generation: Mutex::new(0),
            condvar: Condvar::new(),
        }
    }

    fn notify(&self) {
        let mut generation = self
            .generation
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *generation = generation.wrapping_add(1);
        self.condvar.notify_all();
    }

    fn generation(&self) -> u64 {
        *self
            .generation
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn wait(&self, seen: u64, timeout: Option<Duration>) -> u64 {
        let mut generation = self
            .generation
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *generation != seen {
            return *generation;
        }
        generation = match timeout {
            Some(duration) => self
                .condvar
                .wait_timeout(generation, duration)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0,
            None => self
                .condvar
                .wait(generation)
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        };
        *generation
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StoreFileKey {
    dev: u64,
    ino: u64,
    len: u64,
    mtime_seconds: i64,
    mtime_nanoseconds: i64,
}

impl StoreFileKey {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            len: metadata.len(),
            mtime_seconds: metadata.mtime(),
            mtime_nanoseconds: metadata.mtime_nsec(),
        }
    }
}

#[derive(Debug)]
struct StoreCacheEntry {
    key: StoreFileKey,
    data: Arc<SchedulerData>,
}

#[derive(Debug, Clone)]
pub struct SchedulerStore {
    path: PathBuf,
    lock_timeout: Duration,
    pending_hint: Arc<AtomicBool>,
    notification_wake_fd: Arc<AtomicI32>,
    wake: Arc<StoreWake>,
    armed_wait: Arc<AtomicU64>,
    cache: Arc<Mutex<Option<StoreCacheEntry>>>,
}

impl SchedulerStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock_timeout: DEFAULT_STORE_LOCK_TIMEOUT,
            pending_hint: Arc::new(AtomicBool::new(true)),
            notification_wake_fd: Arc::new(AtomicI32::new(-1)),
            wake: Arc::new(StoreWake::new()),
            armed_wait: Arc::new(AtomicU64::new(0)),
            cache: Arc::new(Mutex::new(None)),
        }
    }

    pub fn with_lock_timeout(path: impl Into<PathBuf>, lock_timeout: Duration) -> Self {
        Self {
            path: path.into(),
            lock_timeout,
            pending_hint: Arc::new(AtomicBool::new(true)),
            notification_wake_fd: Arc::new(AtomicI32::new(-1)),
            wake: Arc::new(StoreWake::new()),
            armed_wait: Arc::new(AtomicU64::new(0)),
            cache: Arc::new(Mutex::new(None)),
        }
    }

    pub fn has_pending_notifications_hint(&self) -> bool {
        self.pending_hint.load(Ordering::Acquire)
    }

    pub fn set_notification_wake_fd(&self, fd: libc::c_int) {
        self.notification_wake_fd.store(fd, Ordering::Release);
        if self.has_pending_notifications_hint() {
            self.notify_notification_wake_fd();
        }
    }

    pub fn clear_notification_wake_fd(&self) {
        self.notification_wake_fd.store(-1, Ordering::Release);
    }

    fn notify_notification_wake_fd(&self) {
        let fd = self.notification_wake_fd.load(Ordering::Acquire);
        if fd < 0 {
            return;
        }
        let byte = [1u8; 1];
        let _ = unsafe { libc::write(fd, byte.as_ptr().cast(), 1) };
    }

    pub fn wake_generation(&self) -> u64 {
        self.wake.generation()
    }

    pub fn wait_for_wake(&self, seen: u64, timeout: Option<Duration>) -> u64 {
        self.wake.wait(seen, timeout)
    }

    pub fn notify_wake(&self) {
        self.wake.notify();
    }

    pub fn arm_wait(&self, seen: u64) {
        self.armed_wait.store(seen, Ordering::Release);
    }

    pub fn armed_wait(&self) -> u64 {
        self.armed_wait.load(Ordering::Acquire)
    }

    fn record_pending_hint(&self, data: &SchedulerData) {
        let pending = data
            .notifications()
            .iter()
            .any(|notification| !notification.is_delivered());
        self.pending_hint.store(pending, Ordering::Release);
        if pending {
            self.notify_notification_wake_fd();
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn store_lock_path(&self) -> PathBuf {
        scheduler_store_lock_path(&self.path)
    }

    pub fn owner_lock_path(&self) -> PathBuf {
        scheduler_owner_lock_path(&self.path)
    }

    pub fn acquire_owner_lock(&self) -> Result<SchedulerOwnerLock, SchedulerError> {
        SchedulerOwnerLock::acquire(&self.path)
    }

    fn acquire_store_lock(&self) -> Result<FileLock, SchedulerError> {
        FileLock::acquire(&self.store_lock_path(), self.lock_timeout)
    }

    pub fn load(&self) -> Result<SchedulerData, SchedulerError> {
        let _lock = self.acquire_store_lock()?;
        let data = self.read_unlocked()?;
        self.record_pending_hint(&data);
        Ok(data)
    }

    pub fn load_shared(&self) -> Result<Arc<SchedulerData>, SchedulerError> {
        let _lock = self.acquire_store_lock()?;
        let data = self.read_shared_unlocked()?;
        self.record_pending_hint(&data);
        Ok(data)
    }

    pub fn update<T>(
        &self,
        update: impl FnOnce(&mut SchedulerData) -> Result<T, SchedulerError>,
    ) -> Result<T, SchedulerError> {
        match self.update_checked(update)? {
            Ok(value) => Ok(value),
            Err(error) => Err(error),
        }
    }

    pub fn update_checked<T, E>(
        &self,
        update: impl FnOnce(&mut SchedulerData) -> Result<T, E>,
    ) -> Result<Result<T, E>, SchedulerError> {
        let _lock = self.acquire_store_lock()?;
        let mut data = (*self.read_shared_unlocked()?).clone();
        match update(&mut data) {
            Ok(value) => {
                data.enforce_retention();
                data.validate()?;
                self.write_unlocked(&data)?;
                self.record_pending_hint(&data);
                Ok(Ok(value))
            }
            Err(error) => Ok(Err(error)),
        }
    }

    pub fn update_optional<T, E>(
        &self,
        update: impl FnOnce(&mut SchedulerData) -> Result<Option<T>, E>,
    ) -> Result<Result<Option<T>, E>, SchedulerError> {
        let _lock = self.acquire_store_lock()?;
        let mut data = (*self.read_shared_unlocked()?).clone();
        match update(&mut data) {
            Ok(Some(value)) => {
                data.enforce_retention();
                data.validate()?;
                self.write_unlocked(&data)?;
                self.record_pending_hint(&data);
                Ok(Ok(Some(value)))
            }
            Ok(None) => Ok(Ok(None)),
            Err(error) => Ok(Err(error)),
        }
    }

    pub fn add_job(
        &self,
        now_ms: u64,
        new_job: NewJob,
    ) -> Result<AddJobOutcome, SchedulerError> {
        let _lock = self.acquire_store_lock()?;
        let mut data = (*self.read_shared_unlocked()?).clone();
        let outcome = data.add_job(now_ms, new_job)?;
        if outcome.is_created() {
            data.enforce_retention();
            data.validate()?;
            self.write_unlocked(&data)?;
            self.record_pending_hint(&data);
        }
        Ok(outcome)
    }

    pub fn save(&self, data: &SchedulerData) -> Result<(), SchedulerError> {
        let _lock = self.acquire_store_lock()?;
        let mut normalized = data.clone();
        normalized.enforce_retention();
        normalized.validate()?;
        self.write_unlocked(&normalized)?;
        self.record_pending_hint(&normalized);
        Ok(())
    }

    fn read_unlocked(&self) -> Result<SchedulerData, SchedulerError> {
        let data = self.read_shared_unlocked()?;
        Ok((*data).clone())
    }

    fn read_shared_unlocked(&self) -> Result<Arc<SchedulerData>, SchedulerError> {
        let path_label = self.path.display().to_string();
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let mut cache = self
                    .cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *cache = None;
                return Ok(Arc::new(SchedulerData::default()));
            }
            Err(error) => {
                return Err(SchedulerError::StoreIo {
                    path: path_label,
                    message: error.to_string(),
                });
            }
        };
        let metadata = file.metadata().map_err(|error| SchedulerError::StoreIo {
            path: path_label.clone(),
            message: error.to_string(),
        })?;
        let key = StoreFileKey::from_metadata(&metadata);
        {
            let cache = self
                .cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(entry) = cache.as_ref() {
                if entry.key == key {
                    return Ok(entry.data.clone());
                }
            }
        }
        if metadata.len() > MAX_SCHEDULER_FILE_BYTES {
            return Err(SchedulerError::StoreTooLarge {
                path: path_label,
                limit: MAX_SCHEDULER_FILE_BYTES,
            });
        }
        let mut bytes = Vec::new();
        file.take(MAX_SCHEDULER_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| SchedulerError::StoreIo {
                path: path_label.clone(),
                message: error.to_string(),
            })?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_SCHEDULER_FILE_BYTES {
            return Err(SchedulerError::StoreTooLarge {
                path: path_label,
                limit: MAX_SCHEDULER_FILE_BYTES,
            });
        }
        let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
            SchedulerError::StoreDecode {
                path: path_label.clone(),
                message: error.to_string(),
            }
        })?;
        let Some(version) = value
            .get("schema_version")
            .and_then(Value::as_u64)
            .and_then(|version| u32::try_from(version).ok())
        else {
            return Err(SchedulerError::StoreDecode {
                path: path_label,
                message: "missing or invalid schema_version".to_owned(),
            });
        };
        if version != SCHEDULER_SCHEMA_VERSION {
            return Err(SchedulerError::SchemaVersion {
                path: path_label,
                found: version,
                supported: SCHEDULER_SCHEMA_VERSION,
            });
        }
        let mut data: SchedulerData = serde_json::from_value(value).map_err(|error| {
            SchedulerError::StoreDecode {
                path: path_label.clone(),
                message: error.to_string(),
            }
        })?;
        data.validate().map_err(|error| SchedulerError::StoreDecode {
            path: path_label,
            message: error.to_string(),
        })?;
        data.enforce_retention();
        let shared = Arc::new(data);
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *cache = Some(StoreCacheEntry {
            key,
            data: shared.clone(),
        });
        Ok(shared)
    }

    fn cache_store(&self, data: &SchedulerData) {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match fs::metadata(&self.path) {
            Ok(metadata) => {
                *cache = Some(StoreCacheEntry {
                    key: StoreFileKey::from_metadata(&metadata),
                    data: Arc::new(data.clone()),
                });
            }
            Err(_) => {
                *cache = None;
            }
        }
    }

    fn write_unlocked(&self, data: &SchedulerData) -> Result<(), SchedulerError> {
        let path_label = self.path.display().to_string();
        create_parent(&self.path)?;
        let encoded = serde_json::to_vec_pretty(data)
            .map_err(|error| SchedulerError::Encode(error.to_string()))?;
        if u64::try_from(encoded.len()).unwrap_or(u64::MAX) > MAX_SCHEDULER_FILE_BYTES {
            return Err(SchedulerError::StoreTooLarge {
                path: path_label,
                limit: MAX_SCHEDULER_FILE_BYTES,
            });
        }
        let temp_path = with_file_suffix(&self.path, ".tmp");
        let temp_label = temp_path.display().to_string();
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&temp_path)
            .map_err(|error| SchedulerError::StoreIo {
                path: temp_label.clone(),
                message: error.to_string(),
            })?;
        file.write_all(&encoded)
            .map_err(|error| SchedulerError::StoreIo {
                path: temp_label.clone(),
                message: error.to_string(),
            })?;
        file.flush().map_err(|error| SchedulerError::StoreIo {
            path: temp_label.clone(),
            message: error.to_string(),
        })?;
        file.sync_all().map_err(|error| SchedulerError::StoreIo {
            path: temp_label,
            message: error.to_string(),
        })?;
        drop(file);
        fs::rename(&temp_path, &self.path).map_err(|error| SchedulerError::StoreIo {
            path: path_label.clone(),
            message: error.to_string(),
        })?;
        sync_parent_dir(&self.path)?;
        self.cache_store(data);
        self.wake.notify();
        Ok(())
    }
}

fn sync_parent_dir(path: &Path) -> Result<(), SchedulerError> {
    let parent = store_parent(path).unwrap_or_else(|| Path::new("."));
    let dir = File::open(parent).map_err(|error| SchedulerError::StoreIo {
        path: path.display().to_string(),
        message: error.to_string(),
    })?;
    match dir.sync_all() {
        Ok(()) => Ok(()),
        Err(error)
            if error.kind() == ErrorKind::InvalidInput
                || error.kind() == ErrorKind::Unsupported =>
        {
            Ok(())
        }
        Err(error) => Err(SchedulerError::StoreIo {
            path: path.display().to_string(),
            message: error.to_string(),
        }),
    }
}
