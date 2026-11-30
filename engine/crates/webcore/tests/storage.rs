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
