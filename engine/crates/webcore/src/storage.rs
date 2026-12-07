//! WHATWG HTML §11.2 Origin-partitioned WebStorage (`localStorage` /
//! `sessionStorage`) with UTF-16 quota accounting and a global memory budget.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

/// Default per-origin storage quota: 5 MiB of UTF-16 key + value bytes.
pub const DEFAULT_QUOTA_BYTES: usize = 5 * 1024 * 1024;

/// Default global memory budget across all origins in a [`StorageManager`]:
/// 50 MiB of UTF-16 key + value bytes.
pub const DEFAULT_GLOBAL_BUDGET_BYTES: usize = 50 * 1024 * 1024;

/// Errors returned by WebStorage operations.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum StorageError {
    /// Storing the key/value pair would exceed the per-origin quota or global
    /// storage budget (`QuotaExceededError`).
    QuotaExceeded,
    /// Storage access is disallowed for opaque (`"null"`) or invalid origins
    /// (`SecurityError`).
    SecurityError,
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::QuotaExceeded => f.write_str("storage quota exceeded"),
            StorageError::SecurityError => {
                f.write_str("storage access denied for opaque or invalid origin")
            }
        }
    }
}

impl std::error::Error for StorageError {}

/// Errors returned by [`StorageManager::save_to_file`] and
/// [`StorageManager::load_from_file`].
#[derive(Debug)]
pub enum StorageIoError {
    /// Underlying filesystem I/O failure.
    Io(io::Error),
    /// The serialized profile file has an invalid header, version, framing,
    /// UTF-8 sequence, duplicate entry, or checksum mismatch.
    CorruptFormat(&'static str),
    /// Stored data violates origin validation or per-origin / global quota
    /// limits.
    Storage(StorageError),
}

impl fmt::Display for StorageIoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageIoError::Io(err) => write!(f, "storage I/O error: {err}"),
            StorageIoError::CorruptFormat(msg) => write!(f, "corrupt storage file: {msg}"),
            StorageIoError::Storage(err) => write!(f, "storage policy error: {err}"),
        }
    }
}

impl std::error::Error for StorageIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StorageIoError::Io(err) => Some(err),
            StorageIoError::Storage(err) => Some(err),
            StorageIoError::CorruptFormat(_) => None,
        }
    }
}

impl From<io::Error> for StorageIoError {
    fn from(err: io::Error) -> Self {
        StorageIoError::Io(err)
    }
}

impl From<StorageError> for StorageIoError {
    fn from(err: StorageError) -> Self {
        StorageIoError::Storage(err)
    }
}

/// Describes a mutation to a [`StorageArea`], suitable for constructing a DOM
/// `StorageEvent`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StorageChange {
    pub key: Option<String>,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
}

/// Computes the number of UTF-16 bytes (`2 * utf16_code_units`) occupied by
/// `s`.
#[inline]
pub fn utf16_byte_len(s: &str) -> usize {
    let code_units = if s.is_ascii() {
        s.len()
    } else {
        s.encode_utf16().count()
    };
    code_units.saturating_mul(2)
}

/// Validates a serialized tuple origin (e.g., `"https://example.com"` or
/// `"http://localhost:8080"`), rejecting opaque `"null"` and malformed origins
/// with [`StorageError::SecurityError`].
pub fn validate_origin(origin: &str) -> Result<(), StorageError> {
    if origin.is_empty() || origin.eq_ignore_ascii_case("null") {
        return Err(StorageError::SecurityError);
    }
    let Some((scheme, authority)) = origin.split_once("://") else {
        return Err(StorageError::SecurityError);
    };
    if scheme.is_empty()
        || authority.is_empty()
        || !scheme.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        || authority
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b == b'/')
    {
        return Err(StorageError::SecurityError);
    }
    Ok(())
}

/// A single WebStorage area (per-origin `localStorage` or per-tab
/// `sessionStorage`) enforcing strict UTF-16 byte quota limits.
#[derive(Clone, Debug)]
pub struct StorageArea {
    entries: Vec<(String, String)>,
    index: HashMap<String, usize>,
    bytes_used: usize,
    quota_bytes: usize,
}

impl Default for StorageArea {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageArea {
    /// Creates an empty storage area with [`DEFAULT_QUOTA_BYTES`] (5 MiB).
    pub fn new() -> Self {
        Self::with_quota(DEFAULT_QUOTA_BYTES)
    }

    /// Creates an empty storage area with a custom byte quota.
    pub fn with_quota(quota_bytes: usize) -> Self {
        Self {
            entries: Vec::new(),
            index: HashMap::new(),
            bytes_used: 0,
            quota_bytes,
        }
    }

    /// Number of stored key/value pairs.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` if no key/value pairs are stored.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Total UTF-16 bytes currently accounted for keys and values.
    #[inline]
    pub fn bytes_used(&self) -> usize {
        self.bytes_used
    }

    /// Configured maximum UTF-16 byte quota for this storage area.
    #[inline]
    pub fn quota_bytes(&self) -> usize {
        self.quota_bytes
    }

    /// Returns the key at `index`, or `None` if `index >= self.len()`.
    #[inline]
    pub fn key(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(|(k, _)| k.as_str())
    }

    /// Returns the value associated with `key`, if present.
    #[inline]
    pub fn get_item(&self, key: &str) -> Option<&str> {
        let &pos = self.index.get(key)?;
        self.entries.get(pos).map(|(_, v)| v.as_str())
    }

    /// Iterates over all stored `(key, value)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// Computes the resulting `bytes_used` if `(key, value)` were stored, or
    /// `None` on arithmetic overflow.
    fn projected_bytes_used(&self, key: &str, value: &str) -> Option<usize> {
        let new_val_bytes = utf16_byte_len(value);
        if let Some(&pos) = self.index.get(key)
            && let Some((_, existing_val)) = self.entries.get(pos)
        {
            let old_val_bytes = utf16_byte_len(existing_val);
            self.bytes_used
                .saturating_sub(old_val_bytes)
                .checked_add(new_val_bytes)
        } else {
            let entry_bytes = utf16_byte_len(key).checked_add(new_val_bytes)?;
            self.bytes_used.checked_add(entry_bytes)
        }
    }

    /// Stores `key -> value`, enforcing the UTF-16 byte quota BEFORE
    /// allocating past quota.
    ///
    /// Returns:
    /// - `Ok(None)` if `key` already held an identical value (no-op per HTML
    ///   §11.2.1).
    /// - `Ok(Some(change))` if the area was modified.
    /// - `Err(StorageError::QuotaExceeded)` if the write would exceed
    ///   [`quota_bytes`](Self::quota_bytes), leaving existing data untouched.
    pub fn set_item(
        &mut self,
        key: &str,
        value: &str,
    ) -> Result<Option<StorageChange>, StorageError> {
        self.set_item_with_ceiling(key, value, self.quota_bytes)
    }

    fn set_item_with_ceiling(
        &mut self,
        key: &str,
        value: &str,
        effective_ceiling: usize,
    ) -> Result<Option<StorageChange>, StorageError> {
        if let Some(&pos) = self.index.get(key)
            && let Some((_, existing_val)) = self.entries.get(pos)
            && existing_val == value
        {
            return Ok(None);
        }

        let ceiling = self.quota_bytes.min(effective_ceiling);
        let Some(new_total) = self.projected_bytes_used(key, value) else {
            return Err(StorageError::QuotaExceeded);
        };
        if new_total > ceiling {
            return Err(StorageError::QuotaExceeded);
        }

        let mut owned_value = String::new();
        let mut change_value = String::new();
        let mut change_key = String::new();
        if owned_value.try_reserve_exact(value.len()).is_err()
            || change_value.try_reserve_exact(value.len()).is_err()
            || change_key.try_reserve_exact(key.len()).is_err()
        {
            return Err(StorageError::QuotaExceeded);
        }
        owned_value.push_str(value);
        change_value.push_str(value);
        change_key.push_str(key);

        if let Some(&pos) = self.index.get(key)
            && let Some((_, slot_val)) = self.entries.get_mut(pos)
        {
            let old_value = std::mem::replace(slot_val, owned_value);
            self.bytes_used = new_total;
            return Ok(Some(StorageChange {
                key: Some(change_key),
                old_value: Some(old_value),
                new_value: Some(change_value),
            }));
        }

        // New key insertion: reserve space up front before mutating either map.
        let mut owned_key_entry = String::new();
        let mut owned_key_index = String::new();
        if owned_key_entry.try_reserve_exact(key.len()).is_err()
            || owned_key_index.try_reserve_exact(key.len()).is_err()
            || self.entries.try_reserve(1).is_err()
            || self.index.try_reserve(1).is_err()
        {
            return Err(StorageError::QuotaExceeded);
        }
        owned_key_entry.push_str(key);
        owned_key_index.push_str(key);

        let new_pos = self.entries.len();
        self.entries.push((owned_key_entry, owned_value));
        self.index.insert(owned_key_index, new_pos);
        self.bytes_used = new_total;

        Ok(Some(StorageChange {
            key: Some(change_key),
            old_value: None,
            new_value: Some(change_value),
        }))
    }

    /// Removes `key`, returning a [`StorageChange`] if it existed.
    pub fn remove_item(&mut self, key: &str) -> Option<StorageChange> {
        let pos = self.index.remove(key)?;
        let (removed_key, old_value) = self.entries.swap_remove(pos);
        if let Some((moved_key, _)) = self.entries.get(pos)
            && let Some(idx_slot) = self.index.get_mut(moved_key.as_str())
        {
            *idx_slot = pos;
        }
        let freed = utf16_byte_len(&removed_key).saturating_add(utf16_byte_len(&old_value));
        self.bytes_used = self.bytes_used.saturating_sub(freed);
        Some(StorageChange {
            key: Some(removed_key),
            old_value: Some(old_value),
            new_value: None,
        })
    }

    /// Removes all entries. Returns `true` if the storage area was non-empty
    /// before clearing, or `false` if already empty.
    pub fn clear(&mut self) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        self.entries.clear();
        self.index.clear();
        self.bytes_used = 0;
        true
    }

    /// Releases unused capacity in internal tables and stored strings.
    pub fn shrink_to_fit(&mut self) {
        for (k, v) in &mut self.entries {
            k.shrink_to_fit();
            v.shrink_to_fit();
        }
        self.entries.shrink_to_fit();
        self.index.shrink_to_fit();
    }
}

/// Origin-partitioned manager for WebStorage areas with both per-origin quotas
/// and a global cross-origin memory budget.
#[derive(Clone, Debug)]
pub struct StorageManager {
    origins: HashMap<String, StorageArea>,
    per_origin_quota_bytes: usize,
    global_budget_bytes: usize,
    total_bytes_used: usize,
}

impl Default for StorageManager {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageManager {
    /// Creates an empty storage manager with default 5 MiB per-origin quota
    /// and 50 MiB global budget.
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_QUOTA_BYTES, DEFAULT_GLOBAL_BUDGET_BYTES)
    }

    /// Creates an empty storage manager with custom per-origin and global byte
    /// limits.
    pub fn with_limits(per_origin_quota_bytes: usize, global_budget_bytes: usize) -> Self {
        Self {
            origins: HashMap::new(),
            per_origin_quota_bytes,
            global_budget_bytes,
            total_bytes_used: 0,
        }
    }

    /// Per-origin UTF-16 byte quota.
    #[inline]
    pub fn per_origin_quota_bytes(&self) -> usize {
        self.per_origin_quota_bytes
    }

    /// Global UTF-16 byte budget across all origins.
    #[inline]
    pub fn global_budget_bytes(&self) -> usize {
        self.global_budget_bytes
    }

    /// Total UTF-16 bytes currently used across all origins.
    #[inline]
    pub fn total_bytes_used(&self) -> usize {
        self.total_bytes_used
    }

    /// Number of origins currently tracked in the manager.
    #[inline]
    pub fn origin_count(&self) -> usize {
        self.origins.len()
    }

    /// Returns a read-only view of an origin's [`StorageArea`], if it exists.
    pub fn area(&self, origin: &str) -> Result<Option<&StorageArea>, StorageError> {
        validate_origin(origin)?;
        Ok(self.origins.get(origin))
    }

    /// Returns the number of stored entries for `origin`.
    pub fn len(&self, origin: &str) -> Result<usize, StorageError> {
        validate_origin(origin)?;
        Ok(self.origins.get(origin).map_or(0, StorageArea::len))
    }

    /// Returns the `index`-th key for `origin`, if present.
    pub fn key(&self, origin: &str, index: usize) -> Result<Option<&str>, StorageError> {
        validate_origin(origin)?;
        Ok(self.origins.get(origin).and_then(|a| a.key(index)))
    }

    /// Reads `key` from `origin`'s storage partition.
    pub fn get_item(&self, origin: &str, key: &str) -> Result<Option<&str>, StorageError> {
        validate_origin(origin)?;
        Ok(self.origins.get(origin).and_then(|a| a.get_item(key)))
    }

    /// Returns the UTF-16 bytes currently used by `origin`.
    pub fn origin_bytes_used(&self, origin: &str) -> Result<usize, StorageError> {
        validate_origin(origin)?;
        Ok(self.origins.get(origin).map_or(0, StorageArea::bytes_used))
    }

    /// Writes `key -> value` into `origin`'s storage partition, enforcing
    /// origin validation, per-origin quota, and the global memory budget.
    pub fn set_item(
        &mut self,
        origin: &str,
        key: &str,
        value: &str,
    ) -> Result<Option<StorageChange>, StorageError> {
        validate_origin(origin)?;

        let existing_origin_bytes = self.origins.get(origin).map_or(0, StorageArea::bytes_used);
        let other_origins_bytes = self.total_bytes_used.saturating_sub(existing_origin_bytes);
        let remaining_global_for_origin = self
            .global_budget_bytes
            .saturating_sub(other_origins_bytes);
        let effective_ceiling = self
            .per_origin_quota_bytes
            .min(remaining_global_for_origin);

        if let Some(area) = self.origins.get_mut(origin) {
            let change = area.set_item_with_ceiling(key, value, effective_ceiling)?;
            self.total_bytes_used = other_origins_bytes.saturating_add(area.bytes_used());
            return Ok(change);
        }

        // New origin: construct area and validate quota before inserting into
        // `self.origins` so failed writes leave no empty origin entry behind.
        let mut area = StorageArea::with_quota(self.per_origin_quota_bytes);
        let change = area.set_item_with_ceiling(key, value, effective_ceiling)?;
        let new_origin_bytes = area.bytes_used();

        let mut origin_key = String::new();
        if origin_key.try_reserve_exact(origin.len()).is_err()
            || self.origins.try_reserve(1).is_err()
        {
            return Err(StorageError::QuotaExceeded);
        }
        origin_key.push_str(origin);
        self.origins.insert(origin_key, area);
        self.total_bytes_used = other_origins_bytes.saturating_add(new_origin_bytes);
        Ok(change)
    }

    /// Removes `key` from `origin`'s storage partition.
    pub fn remove_item(
        &mut self,
        origin: &str,
        key: &str,
    ) -> Result<Option<StorageChange>, StorageError> {
        validate_origin(origin)?;
        let Some(area) = self.origins.get_mut(origin) else {
            return Ok(None);
        };
        let before = area.bytes_used();
        let change = area.remove_item(key);
        let after = area.bytes_used();
        self.total_bytes_used = self
            .total_bytes_used
            .saturating_sub(before.saturating_sub(after));
        if area.is_empty() {
            self.origins.remove(origin);
        }
        Ok(change)
    }

    /// Clears all entries for `origin`. Returns `true` if `origin` had any
    /// stored data.
    pub fn clear_origin(&mut self, origin: &str) -> Result<bool, StorageError> {
        validate_origin(origin)?;
        let Some(mut area) = self.origins.remove(origin) else {
            return Ok(false);
        };
        let before = area.bytes_used();
        let cleared = area.clear();
        self.total_bytes_used = self.total_bytes_used.saturating_sub(before);
        Ok(cleared)
    }

    /// Evicts `origin`'s storage partition to reclaim memory under pressure.
    /// Returns the number of UTF-16 bytes reclaimed.
    pub fn trim_origin(&mut self, origin: &str) -> usize {
        let Some(area) = self.origins.remove(origin) else {
            return 0;
        };
        let freed = area.bytes_used();
        self.total_bytes_used = self.total_bytes_used.saturating_sub(freed);
        freed
    }

    /// Clears and drops every origin's storage area and shrinks internal
    /// capacity.
    pub fn clear_all(&mut self) {
        self.origins.clear();
        self.origins.shrink_to_fit();
        self.total_bytes_used = 0;
    }

    /// Drops empty origin entries and shrinks capacity across all remaining
    /// storage areas without deleting stored keys.
    pub fn shrink_to_fit(&mut self) {
        self.origins.retain(|_, area| !area.is_empty());
        for area in self.origins.values_mut() {
            area.shrink_to_fit();
        }
        self.origins.shrink_to_fit();
    }

    /// Atomically persists all non-empty origin partitions to `path` using a
    /// versioned, checksummed, length-prefixed binary format.
    ///
    /// Writes to a sibling temporary file (`path.with_extension("tmp")`),
    /// flushes and syncs it to disk, and atomically renames it over `path` so
    /// crashes mid-write never corrupt an existing profile.
    pub fn save_to_file(&self, path: &Path) -> Result<(), StorageIoError> {
        let tmp_path = temp_path_for(path);
        let write_result = self.write_to_temp_file(&tmp_path);
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(StorageIoError::Io(err));
        }
        Ok(())
    }

    fn write_to_temp_file(&self, tmp_path: &Path) -> Result<(), StorageIoError> {
        let file = File::create(tmp_path)?;
        let mut writer = HashingWriter::new(BufWriter::new(file));

        // Deterministic origin ordering; omit empty partitions.
        let mut non_empty: Vec<(&str, &StorageArea)> = self
            .origins
            .iter()
            .filter(|(_, area)| !area.is_empty())
            .map(|(origin, area)| (origin.as_str(), area))
            .collect();
        non_empty.sort_unstable_by_key(|(origin, _)| *origin);

        let origin_count = u32::try_from(non_empty.len())
            .map_err(|_| StorageIoError::CorruptFormat("origin count overflows u32"))?;

        writer.write_all(&STORAGE_FILE_MAGIC)?;
        writer.write_u32(STORAGE_FILE_VERSION)?;
        writer.write_u32(origin_count)?;

        for (origin, area) in non_empty {
            writer.write_len_str(origin)?;
            let entry_count = u32::try_from(area.len())
                .map_err(|_| StorageIoError::CorruptFormat("entry count overflows u32"))?;
            writer.write_u32(entry_count)?;
            for (k, v) in area.iter() {
                writer.write_len_str(k)?;
                writer.write_len_str(v)?;
            }
        }

        let checksum = writer.finish_checksum();
        let mut inner = writer.into_inner();
        inner.write_all(&checksum.to_le_bytes())?;
        inner.flush()?;
        let file = inner
            .into_inner()
            .map_err(|e| StorageIoError::Io(e.into_error()))?;
        file.sync_all()?;
        Ok(())
    }

    /// Loads a persisted [`StorageManager`] from `path` using the default
    /// 5 MiB per-origin quota and 50 MiB global budget.
    ///
    /// Enforces header magic, format version, checksum, UTF-8 validity, origin
    /// validation, structural bounds, and exact UTF-16 quotas before allocating
    /// so corrupt or hostile files on disk cannot OOM or panic.
    pub fn load_from_file(path: &Path) -> Result<Self, StorageIoError> {
        Self::load_from_file_with_limits(path, DEFAULT_QUOTA_BYTES, DEFAULT_GLOBAL_BUDGET_BYTES)
    }

    /// Loads a persisted [`StorageManager`] from `path`, enforcing custom
    /// per-origin and global UTF-16 byte limits on load.
    pub fn load_from_file_with_limits(
        path: &Path,
        per_origin_quota_bytes: usize,
        global_budget_bytes: usize,
    ) -> Result<Self, StorageIoError> {
        let file = File::open(path)?;
        let file_len = file.metadata()?.len();
        if file_len < STORAGE_MIN_FILE_BYTES {
            return Err(StorageIoError::CorruptFormat("file shorter than header + checksum"));
        }
        let max_file_bytes = (global_budget_bytes as u64)
            .saturating_mul(2)
            .saturating_add(STORAGE_FILE_OVERHEAD_CAP_BYTES);
        if file_len > max_file_bytes {
            return Err(StorageIoError::Storage(StorageError::QuotaExceeded));
        }

        let body_len = file_len - STORAGE_CHECKSUM_BYTES;
        let mut reader = HashingReader::new(BufReader::new(file), body_len);

        let mut magic = [0u8; 8];
        reader.read_body_exact(&mut magic, "truncated magic header")?;
        if magic != STORAGE_FILE_MAGIC {
            return Err(StorageIoError::CorruptFormat("invalid magic header"));
        }

        let version = reader.read_u32("truncated version")?;
        if version != STORAGE_FILE_VERSION {
            return Err(StorageIoError::CorruptFormat("unsupported format version"));
        }

        let origin_count = reader.read_u32("truncated origin count")? as usize;
        if origin_count > MAX_FILE_ORIGINS {
            return Err(StorageIoError::CorruptFormat("origin count exceeds safety limit"));
        }

        let mut mgr = Self::with_limits(per_origin_quota_bytes, global_budget_bytes);
        let mut seen_origins: HashSet<String> = HashSet::new();
        let max_str_utf8_bytes =
            max_utf8_len_for_quota(per_origin_quota_bytes.min(global_budget_bytes));
        let mut total_entries = 0usize;

        for _ in 0..origin_count {
            let origin = reader.read_len_string(
                MAX_ORIGIN_LEN_BYTES,
                "truncated origin",
                "origin length exceeds limit",
                "invalid UTF-8 in origin",
                false,
            )?;
            validate_origin(&origin)?;
            if seen_origins.contains(&origin) {
                return Err(StorageIoError::CorruptFormat("duplicate origin"));
            }
            if seen_origins.try_reserve(1).is_err() {
                return Err(StorageIoError::Storage(StorageError::QuotaExceeded));
            }
            let mut origin_copy = String::new();
            if origin_copy.try_reserve_exact(origin.len()).is_err() {
                return Err(StorageIoError::Storage(StorageError::QuotaExceeded));
            }
            origin_copy.push_str(&origin);
            seen_origins.insert(origin_copy);

            let entry_count = reader.read_u32("truncated entry count")? as usize;
            if entry_count > MAX_ENTRIES_PER_ORIGIN {
                return Err(StorageIoError::CorruptFormat("entry count exceeds safety limit"));
            }
            total_entries = total_entries
                .checked_add(entry_count)
                .filter(|&n| n <= MAX_TOTAL_ENTRIES)
                .ok_or(StorageIoError::CorruptFormat(
                    "total entry count exceeds safety limit",
                ))?;

            for _ in 0..entry_count {
                let key = reader.read_len_string(
                    max_str_utf8_bytes,
                    "truncated key",
                    "key exceeds quota",
                    "invalid UTF-8 in key",
                    true,
                )?;
                let val = reader.read_len_string(
                    max_str_utf8_bytes,
                    "truncated value",
                    "value exceeds quota",
                    "invalid UTF-8 in value",
                    true,
                )?;
                if mgr.get_item(&origin, &key)?.is_some() {
                    return Err(StorageIoError::CorruptFormat("duplicate key in origin"));
                }
                mgr.set_item(&origin, &key, &val)?;
            }
        }

        if reader.remaining_body() != 0 {
            return Err(StorageIoError::CorruptFormat("unexpected trailing body bytes"));
        }

        let computed = reader.checksum();
        let mut expected_bytes = [0u8; 8];
        let mut inner = reader.into_inner();
        inner
            .read_exact(&mut expected_bytes)
            .map_err(|_| StorageIoError::CorruptFormat("truncated checksum"))?;
        let expected = u64::from_le_bytes(expected_bytes);
        if computed != expected {
            return Err(StorageIoError::CorruptFormat("checksum mismatch"));
        }

        let mut extra = [0u8; 1];
        if inner.read(&mut extra)? != 0 {
            return Err(StorageIoError::CorruptFormat("trailing data after checksum"));
        }

        Ok(mgr)
    }
}

const STORAGE_FILE_MAGIC: [u8; 8] = *b"FTHRSTG\0";
const STORAGE_FILE_VERSION: u32 = 1;
const STORAGE_CHECKSUM_BYTES: u64 = 8;
const STORAGE_MIN_FILE_BYTES: u64 = 8 + 4 + 4 + STORAGE_CHECKSUM_BYTES;
const STORAGE_FILE_OVERHEAD_CAP_BYTES: u64 = 16 * 1024 * 1024;
const MAX_FILE_ORIGINS: usize = 65_536;
const MAX_ORIGIN_LEN_BYTES: usize = 4_096;
const MAX_ENTRIES_PER_ORIGIN: usize = 131_072;
const MAX_TOTAL_ENTRIES: usize = 262_144;

const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

#[inline]
fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

/// Exact upper bound on UTF-8 byte length for any string whose UTF-16 byte
/// length is at most `quota_bytes`: each UTF-16 code unit (2 quota bytes)
/// occupies at most 3 UTF-8 bytes (BMP U+0800..U+FFFF); supplementary scalars
/// take 4 UTF-8 bytes for 2 UTF-16 code units (4 quota bytes).
#[inline]
fn max_utf8_len_for_quota(quota_bytes: usize) -> usize {
    (quota_bytes / 2).saturating_mul(3)
}

fn temp_path_for(path: &Path) -> PathBuf {
    if path.extension().and_then(|e| e.to_str()) == Some("tmp") {
        let mut os = path.as_os_str().to_os_string();
        os.push(".part");
        PathBuf::from(os)
    } else {
        path.with_extension("tmp")
    }
}

struct HashingWriter<W> {
    inner: W,
    hash: u64,
}

impl<W: Write> HashingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hash: FNV1A_OFFSET_BASIS,
        }
    }

    fn write_all(&mut self, bytes: &[u8]) -> Result<(), StorageIoError> {
        self.hash = fnv1a_update(self.hash, bytes);
        self.inner.write_all(bytes)?;
        Ok(())
    }

    fn write_u32(&mut self, val: u32) -> Result<(), StorageIoError> {
        self.write_all(&val.to_le_bytes())
    }

    fn write_len_str(&mut self, s: &str) -> Result<(), StorageIoError> {
        let len = u32::try_from(s.len())
            .map_err(|_| StorageIoError::CorruptFormat("string length overflows u32"))?;
        self.write_u32(len)?;
        self.write_all(s.as_bytes())
    }

    fn finish_checksum(&self) -> u64 {
        self.hash
    }

    fn into_inner(self) -> W {
        self.inner
    }
}

struct HashingReader<R> {
    inner: R,
    hash: u64,
    remaining_body: u64,
}

impl<R: Read> HashingReader<R> {
    fn new(inner: R, body_len: u64) -> Self {
        Self {
            inner,
            hash: FNV1A_OFFSET_BASIS,
            remaining_body: body_len,
        }
    }

    fn remaining_body(&self) -> u64 {
        self.remaining_body
    }

    fn checksum(&self) -> u64 {
        self.hash
    }

    fn into_inner(self) -> R {
        self.inner
    }

    fn read_body_exact(&mut self, buf: &mut [u8], trunc_msg: &'static str) -> Result<(), StorageIoError> {
        let len = buf.len() as u64;
        if len > self.remaining_body {
            return Err(StorageIoError::CorruptFormat(trunc_msg));
        }
        self.inner
            .read_exact(buf)
            .map_err(|_| StorageIoError::CorruptFormat(trunc_msg))?;
        self.remaining_body -= len;
        self.hash = fnv1a_update(self.hash, buf);
        Ok(())
    }

    fn read_u32(&mut self, trunc_msg: &'static str) -> Result<u32, StorageIoError> {
        let mut buf = [0u8; 4];
        self.read_body_exact(&mut buf, trunc_msg)?;
        Ok(u32::from_le_bytes(buf))
    }

    fn read_len_string(
        &mut self,
        max_len: usize,
        trunc_msg: &'static str,
        limit_msg: &'static str,
        utf8_msg: &'static str,
        limit_is_quota: bool,
    ) -> Result<String, StorageIoError> {
        let len_u32 = self.read_u32(trunc_msg)?;
        let len = len_u32 as usize;
        if (len as u64) > self.remaining_body {
            return Err(StorageIoError::CorruptFormat(trunc_msg));
        }
        if len > max_len {
            return if limit_is_quota {
                Err(StorageIoError::Storage(StorageError::QuotaExceeded))
            } else {
                Err(StorageIoError::CorruptFormat(limit_msg))
            };
        }
        let mut buf: Vec<u8> = Vec::new();
        buf.try_reserve_exact(len)
            .map_err(|_| StorageIoError::Storage(StorageError::QuotaExceeded))?;
        buf.resize(len, 0);
        self.read_body_exact(&mut buf, trunc_msg)?;
        String::from_utf8(buf).map_err(|_| StorageIoError::CorruptFormat(utf8_msg))
    }
}
