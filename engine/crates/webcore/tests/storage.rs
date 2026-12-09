use feather_webcore::{
    DEFAULT_QUOTA_BYTES, StorageArea, StorageChange, StorageError, StorageManager, utf16_byte_len,
};

#[test]
fn storage_area_crud_changes_and_utf16_accounting() {
    assert_eq!(utf16_byte_len(""), 0);
    assert_eq!(utf16_byte_len("abc"), 6);
    assert_eq!(utf16_byte_len("é中"), 4);
    assert_eq!(utf16_byte_len("😀"), 4); // surrogate pair = 2 UTF-16 code units = 4 bytes

    let mut area = StorageArea::new();
    assert!(area.is_empty());
    assert_eq!(area.len(), 0);
    assert_eq!(area.key(0), None);
    assert_eq!(area.bytes_used(), 0);
    assert!(!area.clear());

    // Insert new key.
    let c1 = area.set_item("k1", "hello").unwrap();
    assert_eq!(
        c1,
        Some(StorageChange {
            key: Some("k1".into()),
            old_value: None,
            new_value: Some("hello".into()),
        })
    );
    assert_eq!(area.len(), 1);
    assert_eq!(area.key(0), Some("k1"));
    assert_eq!(area.get_item("k1"), Some("hello"));
    assert_eq!(area.bytes_used(), utf16_byte_len("k1") + utf16_byte_len("hello"));

    // Setting the exact same value is a no-op (no StorageChange).
    assert_eq!(area.set_item("k1", "hello"), Ok(None));

    // Updating existing key returns old and new values and adjusts bytes_used.
    let c2 = area.set_item("k1", "😀").unwrap();
    assert_eq!(
        c2,
        Some(StorageChange {
            key: Some("k1".into()),
            old_value: Some("hello".into()),
            new_value: Some("😀".into()),
        })
    );
    assert_eq!(area.bytes_used(), 4 + 4);

    // Insert second key, remove first key, verify swap-remove index integrity.
    area.set_item("k2", "v2").unwrap();
    assert_eq!(area.len(), 2);
    let rem = area.remove_item("k1");
    assert_eq!(
        rem,
        Some(StorageChange {
            key: Some("k1".into()),
            old_value: Some("😀".into()),
            new_value: None,
        })
    );
    assert_eq!(area.len(), 1);
    assert_eq!(area.key(0), Some("k2"));
    assert_eq!(area.get_item("k2"), Some("v2"));
    assert_eq!(area.get_item("k1"), None);
    assert_eq!(area.remove_item("missing"), None);
    assert_eq!(area.bytes_used(), utf16_byte_len("k2") + utf16_byte_len("v2"));

    area.shrink_to_fit();
    assert_eq!(area.get_item("k2"), Some("v2"));

    assert!(area.clear());
    assert!(area.is_empty());
    assert_eq!(area.bytes_used(), 0);
    assert!(!area.clear());
}

#[test]
fn storage_area_enforces_exact_5_mib_quota() {
    assert_eq!(DEFAULT_QUOTA_BYTES, 5 * 1024 * 1024);

    let mut area = StorageArea::new();
    // 1 ASCII char = 2 UTF-16 bytes.
    // Key "a" = 2 bytes -> value of (5 MiB / 2 - 1) ASCII chars fills exact 5 MiB.
    let exact_chars = DEFAULT_QUOTA_BYTES / 2 - 1;
    let exact_val = "x".repeat(exact_chars);
    assert!(area.set_item("a", &exact_val).is_ok());
    assert_eq!(area.bytes_used(), DEFAULT_QUOTA_BYTES);

    // Adding even 1 more ASCII character (2 bytes) must fail with QuotaExceeded
    // without mutating existing data.
    assert_eq!(area.set_item("b", ""), Err(StorageError::QuotaExceeded));
    assert_eq!(area.len(), 1);
    assert_eq!(area.bytes_used(), DEFAULT_QUOTA_BYTES);

    // Growing existing key past 5 MiB must also fail and keep old value intact.
    let too_big = "y".repeat(exact_chars + 1);
    assert_eq!(area.set_item("a", &too_big), Err(StorageError::QuotaExceeded));
    assert_eq!(area.get_item("a").map(str::len), Some(exact_chars));
    assert_eq!(area.bytes_used(), DEFAULT_QUOTA_BYTES);

    // Setting identical value at exact quota is still a no-op (Ok(None)).
    assert_eq!(area.set_item("a", &exact_val), Ok(None));

    // Shrinking an existing value while at exact quota succeeds.
    assert!(area.set_item("a", "small").is_ok());
    assert_eq!(area.bytes_used(), 2 + 10);
    area.shrink_to_fit();
    assert_eq!(area.get_item("a"), Some("small"));
}

#[test]
fn storage_manager_origin_isolation_and_opaque_null_security_error() {
    let mut mgr = StorageManager::new();

    // Opaque / invalid origins rejected with SecurityError across all operations.
    for bad in ["null", "NULL", "", "data:text/html,hi", "file://", "https://a.example/path"] {
        assert_eq!(mgr.set_item(bad, "k", "v"), Err(StorageError::SecurityError));
        assert_eq!(mgr.get_item(bad, "k"), Err(StorageError::SecurityError));
        assert_eq!(mgr.remove_item(bad, "k"), Err(StorageError::SecurityError));
        assert_eq!(mgr.clear_origin(bad), Err(StorageError::SecurityError));
        assert_eq!(mgr.len(bad), Err(StorageError::SecurityError));
        assert_eq!(mgr.key(bad, 0), Err(StorageError::SecurityError));
        assert_eq!(mgr.origin_bytes_used(bad), Err(StorageError::SecurityError));
        assert_eq!(mgr.area(bad).err(), Some(StorageError::SecurityError));
    }

    // Distinct origins (host, scheme, port) are strictly isolated.
    mgr.set_item("https://a.example", "token", "secret-a").unwrap();
    mgr.set_item("https://b.example", "token", "secret-b").unwrap();
    mgr.set_item("http://a.example", "token", "plain-a").unwrap();
    mgr.set_item("https://a.example:8443", "token", "port-a").unwrap();

    assert_eq!(mgr.get_item("https://a.example", "token"), Ok(Some("secret-a")));
    assert_eq!(mgr.get_item("https://b.example", "token"), Ok(Some("secret-b")));
    assert_eq!(mgr.get_item("http://a.example", "token"), Ok(Some("plain-a")));
    assert_eq!(mgr.get_item("https://a.example:8443", "token"), Ok(Some("port-a")));
    assert_eq!(mgr.origin_count(), 4);
}

#[test]
fn storage_manager_global_budget_trim_origin_and_clear_all() {
    // Per-origin quota = 100 bytes, global budget = 150 bytes.
    let mut mgr = StorageManager::with_limits(100, 150);

    // Origin A uses 90 bytes (key "a" = 2 bytes, val 44 chars = 88 bytes).
    mgr.set_item("https://a.example", "a", &"x".repeat(44)).unwrap();
    assert_eq!(mgr.origin_bytes_used("https://a.example"), Ok(90));
    assert_eq!(mgr.total_bytes_used(), 90);

    // Origin B tries to use 80 bytes (under its 100-byte per-origin quota,
    // but 90 + 80 = 170 > 150 global budget) -> QuotaExceeded, no empty origin leaked.
    assert_eq!(
        mgr.set_item("https://b.example", "b", &"y".repeat(39)),
        Err(StorageError::QuotaExceeded)
    );
    assert_eq!(mgr.origin_count(), 1);
    assert_eq!(mgr.total_bytes_used(), 90);

    // Origin B writes 60 bytes (90 + 60 = 150 <= 150) -> succeeds!
    mgr.set_item("https://b.example", "b", &"y".repeat(29)).unwrap();
    assert_eq!(mgr.total_bytes_used(), 150);
    assert_eq!(mgr.origin_count(), 2);

    // Trimming Origin A reclaims 90 bytes, letting Origin C write 80 bytes.
    assert_eq!(mgr.trim_origin("https://a.example"), 90);
    assert_eq!(mgr.total_bytes_used(), 60);
    assert_eq!(mgr.get_item("https://a.example", "a"), Ok(None));

    mgr.set_item("https://c.example", "c", &"z".repeat(39)).unwrap();
    assert_eq!(mgr.total_bytes_used(), 140);

    mgr.shrink_to_fit();
    assert_eq!(mgr.get_item("https://b.example", "b").unwrap().map(str::len), Some(29));
    assert_eq!(mgr.get_item("https://c.example", "c").unwrap().map(str::len), Some(39));

    mgr.clear_all();
    assert_eq!(mgr.origin_count(), 0);
    assert_eq!(mgr.total_bytes_used(), 0);
}

#[test]
fn storage_area_empty_keys_and_multi_delete_index_consistency() {
    let mut area = StorageArea::with_quota(128);
    assert!(area.set_item("", "").is_ok());
    assert_eq!(area.len(), 1);
    assert_eq!(area.key(0), Some(""));
    assert_eq!(area.get_item(""), Some(""));
    assert_eq!(area.bytes_used(), 0);

    for i in 0..10 {
        let k = format!("k{i}");
        let v = format!("v{i}");
        area.set_item(&k, &v).unwrap();
    }
    assert_eq!(area.len(), 11);
    assert_eq!(area.bytes_used(), 80);

    // Delete in mixed order (front, middle, back) and verify index consistency.
    for k in ["", "k0", "k5", "k9", "k2", "k7", "k1", "k8", "k3", "k6", "k4"] {
        assert!(area.remove_item(k).is_some(), "expected key {k} to exist");
        for idx in 0..area.len() {
            let key = area.key(idx).expect("valid index");
            assert!(area.get_item(key).is_some());
        }
    }
    assert!(area.is_empty());
    assert_eq!(area.bytes_used(), 0);
}

#[test]
fn storage_manager_ipv6_and_malformed_origin_checks() {
    let mut mgr = StorageManager::new();
    assert!(mgr.set_item("http://[::1]:8080", "k", "v").is_ok());
    assert_eq!(mgr.get_item("http://[::1]:8080", "k"), Ok(Some("v")));

    for bad in [
        "123://example.com",
        " https://example.com",
        "https://example.com ",
        "://example.com",
    ] {
        assert_eq!(mgr.set_item(bad, "k", "v"), Err(StorageError::SecurityError));
    }
}

fn temp_test_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "feather_webcore_storage_{}_{}.bin",
        std::process::id(),
        tag
    ))
}

#[test]
fn storage_manager_atomic_disk_save_load_roundtrip_and_overwrite() {
    use feather_webcore::StorageIoError;

    let path = temp_test_path("roundtrip");
    let tmp_path = path.with_extension("tmp");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&tmp_path);

    // 1. Empty manager round-trip.
    let empty = StorageManager::new();
    empty.save_to_file(&path).unwrap();
    assert!(path.exists());
    assert!(!tmp_path.exists(), "temp file must be atomically renamed away");
    let loaded_empty = StorageManager::load_from_file(&path).unwrap();
    assert_eq!(loaded_empty.origin_count(), 0);
    assert_eq!(loaded_empty.total_bytes_used(), 0);

    // 2. Populated manager with multiple origins, empty key, NUL, newlines, and emoji surrogate pairs.
    let mut mgr = StorageManager::new();
    mgr.set_item("https://alpha.example", "", "").unwrap();
    mgr.set_item("https://alpha.example", "greeting", "hello\0world\r\n😀中").unwrap();
    mgr.set_item("https://alpha.example", "count", "42").unwrap();
    mgr.set_item("http://localhost:8080", "theme", "dark").unwrap();
    mgr.set_item("http://[::1]:9000", "k", "v").unwrap();

    // Atomically overwrite the existing file.
    mgr.save_to_file(&path).unwrap();
    assert!(!tmp_path.exists());

    let loaded = StorageManager::load_from_file(&path).unwrap();
    assert_eq!(loaded.origin_count(), 3);
    assert_eq!(loaded.total_bytes_used(), mgr.total_bytes_used());
    assert_eq!(loaded.get_item("https://alpha.example", ""), Ok(Some("")));
    assert_eq!(
        loaded.get_item("https://alpha.example", "greeting"),
        Ok(Some("hello\0world\r\n😀中"))
    );
    assert_eq!(loaded.get_item("https://alpha.example", "count"), Ok(Some("42")));
    assert_eq!(loaded.get_item("http://localhost:8080", "theme"), Ok(Some("dark")));
    assert_eq!(loaded.get_item("http://[::1]:9000", "k"), Ok(Some("v")));

    // 3. Loading a non-existent path returns Io(NotFound).
    let missing = temp_test_path("does_not_exist");
    let _ = std::fs::remove_file(&missing);
    let err = StorageManager::load_from_file(&missing).unwrap_err();
    assert!(matches!(err, StorageIoError::Io(e) if e.kind() == std::io::ErrorKind::NotFound));

    let _ = std::fs::remove_file(&path);
}

#[test]
fn storage_manager_load_rejects_corrupt_and_hostile_files_without_oom_or_panic() {
    use feather_webcore::StorageIoError;

    fn fnv1a(bytes: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    fn seal(body: Vec<u8>) -> Vec<u8> {
        let mut out = body;
        let csum = fnv1a(&out);
        out.extend_from_slice(&csum.to_le_bytes());
        out
    }

    let path = temp_test_path("hostile");

    // 1. Truncated file (< 24 bytes).
    std::fs::write(&path, b"FTHRSTG").unwrap();
    assert!(matches!(
        StorageManager::load_from_file(&path),
        Err(StorageIoError::CorruptFormat(_))
    ));

    // 2. Bad magic header.
    let mut bad_magic = Vec::new();
    bad_magic.extend_from_slice(b"BADMAGIC");
    bad_magic.extend_from_slice(&1u32.to_le_bytes());
    bad_magic.extend_from_slice(&0u32.to_le_bytes());
    std::fs::write(&path, seal(bad_magic)).unwrap();
    assert!(matches!(
        StorageManager::load_from_file(&path),
        Err(StorageIoError::CorruptFormat(_))
    ));

    // 3. Unsupported version (99).
    let mut bad_ver = Vec::new();
    bad_ver.extend_from_slice(b"FTHRSTG\0");
    bad_ver.extend_from_slice(&99u32.to_le_bytes());
    bad_ver.extend_from_slice(&0u32.to_le_bytes());
    std::fs::write(&path, seal(bad_ver)).unwrap();
    assert!(matches!(
        StorageManager::load_from_file(&path),
        Err(StorageIoError::CorruptFormat(_))
    ));

    // 4. Bit-flipped valid file (checksum mismatch) and trailing garbage.
    let mut good = StorageManager::new();
    good.set_item("https://a.example", "k", "hello").unwrap();
    good.save_to_file(&path).unwrap();
    let mut raw = std::fs::read(&path).unwrap();
    raw[20] ^= 0x01;
    std::fs::write(&path, &raw).unwrap();
    assert!(matches!(
        StorageManager::load_from_file(&path),
        Err(StorageIoError::CorruptFormat(_))
    ));

    good.save_to_file(&path).unwrap();
    let mut trailing = std::fs::read(&path).unwrap();
    trailing.push(0xAA);
    std::fs::write(&path, &trailing).unwrap();
    assert!(matches!(
        StorageManager::load_from_file(&path),
        Err(StorageIoError::CorruptFormat(_))
    ));

    // 5. Hostile 4 GiB origin_count (must reject immediately without OOM!).
    let mut huge_origins = Vec::new();
    huge_origins.extend_from_slice(b"FTHRSTG\0");
    huge_origins.extend_from_slice(&1u32.to_le_bytes());
    huge_origins.extend_from_slice(&u32::MAX.to_le_bytes());
    std::fs::write(&path, seal(huge_origins)).unwrap();
    assert!(matches!(
        StorageManager::load_from_file(&path),
        Err(StorageIoError::CorruptFormat(_))
    ));

    // 6. Hostile 4 GiB string length in a tiny file (must reject before allocating!).
    let mut huge_str = Vec::new();
    huge_str.extend_from_slice(b"FTHRSTG\0");
    huge_str.extend_from_slice(&1u32.to_le_bytes());
    huge_str.extend_from_slice(&1u32.to_le_bytes());
    huge_str.extend_from_slice(&u32::MAX.to_le_bytes());
    std::fs::write(&path, seal(huge_str)).unwrap();
    assert!(matches!(
        StorageManager::load_from_file(&path),
        Err(StorageIoError::CorruptFormat(_))
    ));

    // 7. Invalid UTF-8 in origin.
    let mut bad_utf8 = Vec::new();
    bad_utf8.extend_from_slice(b"FTHRSTG\0");
    bad_utf8.extend_from_slice(&1u32.to_le_bytes());
    bad_utf8.extend_from_slice(&1u32.to_le_bytes());
    bad_utf8.extend_from_slice(&2u32.to_le_bytes());
    bad_utf8.extend_from_slice(&[0xFF, 0xFE]);
    bad_utf8.extend_from_slice(&0u32.to_le_bytes());
    std::fs::write(&path, seal(bad_utf8)).unwrap();
    assert!(matches!(
        StorageManager::load_from_file(&path),
        Err(StorageIoError::CorruptFormat(_))
    ));

    // 8. Opaque "null" origin rejected with SecurityError.
    let mut null_origin = Vec::new();
    null_origin.extend_from_slice(b"FTHRSTG\0");
    null_origin.extend_from_slice(&1u32.to_le_bytes());
    null_origin.extend_from_slice(&1u32.to_le_bytes());
    null_origin.extend_from_slice(&4u32.to_le_bytes());
    null_origin.extend_from_slice(b"null");
    null_origin.extend_from_slice(&0u32.to_le_bytes());
    std::fs::write(&path, seal(null_origin)).unwrap();
    assert!(matches!(
        StorageManager::load_from_file(&path),
        Err(StorageIoError::Storage(StorageError::SecurityError))
    ));

    // 9. Duplicate key inside an origin rejected.
    let mut dup_key = Vec::new();
    dup_key.extend_from_slice(b"FTHRSTG\0");
    dup_key.extend_from_slice(&1u32.to_le_bytes());
    dup_key.extend_from_slice(&1u32.to_le_bytes());
    let origin = b"https://dup.example";
    dup_key.extend_from_slice(&(origin.len() as u32).to_le_bytes());
    dup_key.extend_from_slice(origin);
    dup_key.extend_from_slice(&2u32.to_le_bytes());
    for v in [b"v1", b"v2"] {
        dup_key.extend_from_slice(&1u32.to_le_bytes());
        dup_key.extend_from_slice(b"k");
        dup_key.extend_from_slice(&(v.len() as u32).to_le_bytes());
        dup_key.extend_from_slice(v);
    }
    std::fs::write(&path, seal(dup_key)).unwrap();
    assert!(matches!(
        StorageManager::load_from_file(&path),
        Err(StorageIoError::CorruptFormat(_))
    ));

    // 10. Quota caps enforced strictly on load (both per-origin and global budget!).
    let mut big_mgr = StorageManager::with_limits(200, 300);
    big_mgr.set_item("https://a.example", "a", &"x".repeat(70)).unwrap(); // 142 bytes
    big_mgr.set_item("https://b.example", "b", &"y".repeat(70)).unwrap(); // 142 bytes (total 284)
    big_mgr.save_to_file(&path).unwrap();

    // Per-origin cap (100 < 142) -> QuotaExceeded!
    assert!(matches!(
        StorageManager::load_from_file_with_limits(&path, 100, 300),
        Err(StorageIoError::Storage(StorageError::QuotaExceeded))
    ));
    // Global budget cap (200 < 284) -> QuotaExceeded!
    assert!(matches!(
        StorageManager::load_from_file_with_limits(&path, 200, 200),
        Err(StorageIoError::Storage(StorageError::QuotaExceeded))
    ));
    // Exact fit succeeds!
    let ok = StorageManager::load_from_file_with_limits(&path, 142, 284).unwrap();
    assert_eq!(ok.total_bytes_used(), 284);
    assert_eq!(ok.origin_count(), 2);

    let _ = std::fs::remove_file(&path);
}
