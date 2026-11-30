//! WHATWG HTML §11.2 Origin-partitioned WebStorage (`localStorage` /
//! `sessionStorage`) with UTF-16 quota accounting and a global memory budget.

use std::collections::HashMap;
use std::fmt;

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
}
