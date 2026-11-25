//! Chrome extensions.
//!
//! Unpacked extensions live in `<data dir>\extensions`, one folder each.
//! They are installed into the profile the tabs use, never into the
//! toolbar's own profile: an extension must not be able to see or script
//! the browser's interface.
//!
//! WebView2 keeps an installed extension in the profile, so a folder is
//! only installed again when it is new or its files have changed.
//! Installing an unchanged one would restart it under the pages it is
//! already running in.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    BrowserExtensionRemoveCompletedHandler, ProfileAddBrowserExtensionCompletedHandler,
    ProfileGetBrowserExtensionsCompletedHandler,
};
use windows::core::{HSTRING, Interface, PWSTR};

use crate::view::ComString;

/// What Feather installed from one folder.
#[derive(Serialize, Deserialize, Clone)]
struct Installed {
    id: String,
    /// Fingerprint of the folder's files when it was installed.
    stamp: u64,
}

struct Folder {
    name: String,
    path: PathBuf,
    stamp: u64,
}

pub struct Extensions {
    dir: PathBuf,
    record_path: PathBuf,
    /// Folder name to what was installed from it.
    record: RefCell<HashMap<String, Installed>>,
    synced: Cell<bool>,
}

impl Extensions {
    /// `None` when there is no `extensions` folder: extension support stays off.
    pub fn open(data_dir: &Path) -> Option<Rc<Self>> {
        let dir = data_dir.join("extensions");
        if !dir.is_dir() {
            return None;
        }
        let record_path = data_dir.join("extensions.json");
        let record = std::fs::read_to_string(&record_path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Some(Rc::new(Self {
            dir,
            record_path,
            record: RefCell::new(record),
            synced: Cell::new(false),
        }))
    }

    /// Brings the profile behind `tab` in line with the folders on disk.
    /// Does its work once per run, with the first tab that is created.
    pub fn sync(self: &Rc<Self>, tab: &ICoreWebView2) {
        if self.synced.replace(true) {
            return;
        }
        let profile = tab
            .cast::<ICoreWebView2_13>()
            .and_then(|core| unsafe { core.Profile() })
            .and_then(|profile| profile.cast::<ICoreWebView2Profile7>());
        let Ok(profile) = profile else {
            eprintln!("feather: this WebView2 runtime is too old for extensions");
            return;
        };
        let this = self.clone();
        let target = profile.clone();
        let handler =
            ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |result, list| {
                match (result, list) {
                    (Ok(()), Some(list)) => {
                        this.remove_stale(target, Rc::new(installed_extensions(&list)))
                    }
                    // Without knowing what is installed, change nothing.
                    _ => eprintln!("feather: could not list the installed extensions"),
                }
                Ok(())
            }));
        let _ = unsafe { profile.GetBrowserExtensions(&handler) };
    }

    /// Step one: a folder that was deleted takes its extension with it.
    /// Only extensions Feather installed itself are ever removed, and never
    /// one that a remaining folder still provides. Installing waits until
    /// every removal has finished, so a renamed folder is not installed
    /// while its old self is still being taken out.
    fn remove_stale(self: &Rc<Self>, profile: ICoreWebView2Profile7, installed: Rc<InstalledList>) {
        // If the folder cannot be read nothing is known: change nothing.
        let Some(folders) = self.folders() else {
            eprintln!("feather: could not read {}", self.dir.display());
            return;
        };
        let folders = Rc::new(folders);
        let on_disk = |name: &str| folders.iter().any(|folder| folder.name == name);
        let record = self.record.borrow().clone();
        let mut stale: Vec<(&String, &Installed)> =
            record.iter().filter(|(name, _)| !on_disk(name)).collect();
        stale.sort_by_key(|(name, _)| *name);

        // Counts the removals still running, plus one for this function, so
        // that installing starts exactly once however the callbacks arrive.
        let pending = Rc::new(Cell::new(1usize));
        let settle: Rc<dyn Fn()> = {
            let (this, pending) = (self.clone(), pending.clone());
            let (folders, installed) = (folders.clone(), installed.clone());
            Rc::new(move || {
                pending.set(pending.get() - 1);
                if pending.get() == 0 {
                    this.install(&profile, &folders, &installed);
                }
            })
        };

        let mut removing: Vec<&str> = Vec::new();
        for (name, entry) in stale {
            let id = entry.id.as_str();
            let still_provided = record
                .iter()
                .any(|(other, entry)| entry.id == id && on_disk(other));
            let extension = installed.iter().find(|(known, _)| known == id);
            let Some((_, extension)) = extension.filter(|_| !still_provided) else {
                // Not installed any more, or another folder provides it.
                self.record.borrow_mut().remove(name);
                continue;
            };
            if removing.contains(&id) {
                // A second deleted folder held the same extension.
                self.record.borrow_mut().remove(name);
                continue;
            }
            removing.push(id);
            pending.set(pending.get() + 1);
            let (this, removed, name) = (self.clone(), settle.clone(), name.clone());
            let done = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |result| {
                // The folder is forgotten only once the removal has worked;
                // otherwise the next start tries again.
                if result.is_ok() {
                    this.record.borrow_mut().remove(&name);
                    this.save();
                }
                removed();
                Ok(())
            }));
            if unsafe { extension.Remove(&done) }.is_err() {
                settle();
            }
        }
        self.save();
        settle();
    }

    /// Step two: install the folders that are new or have changed.
    fn install(
        self: &Rc<Self>,
        profile: &ICoreWebView2Profile7,
        folders: &[Folder],
        installed: &Rc<InstalledList>,
    ) {
        for folder in folders {
            let previous = self.record.borrow().get(&folder.name).cloned();
            let up_to_date = previous.as_ref().is_some_and(|entry| {
                entry.stamp == folder.stamp && installed.iter().any(|(id, _)| *id == entry.id)
            });
            if up_to_date {
                continue;
            }
            let (this, installed) = (self.clone(), installed.clone());
            let (name, stamp) = (folder.name.clone(), folder.stamp);
            let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(
                move |result, extension| {
                    match (result, extension) {
                        (Ok(()), Some(extension)) => {
                            let id = extension_id(&extension);
                            let entry = Installed {
                                id: id.clone(),
                                stamp,
                            };
                            this.record.borrow_mut().insert(name, entry);
                            this.save();
                            // The folder now holds a different extension:
                            // the one it held before must not linger.
                            if let Some(old) = previous.filter(|old| old.id != id) {
                                this.remove_orphan(&old.id, &installed);
                            }
                        }
                        (Err(error), _) => {
                            eprintln!("feather: could not install extension \"{name}\": {error}")
                        }
                        _ => {}
                    }
                    Ok(())
                },
            ));
            let path = HSTRING::from(folder.path.as_path());
            let _ = unsafe { profile.AddBrowserExtension(&path, &handler) };
        }
    }

    /// Removes an extension that no folder in the record provides any more.
    fn remove_orphan(&self, id: &str, installed: &InstalledList) {
        if self.record.borrow().values().any(|entry| entry.id == id) {
            return;
        }
        if let Some((_, extension)) = installed.iter().find(|(known, _)| known == id) {
            let done = BrowserExtensionRemoveCompletedHandler::create(Box::new(|_| Ok(())));
            let _ = unsafe { extension.Remove(&done) };
        }
    }

    /// Every sub-folder that holds a manifest, in a stable order. `None`
    /// when the extensions folder itself cannot be read.
    fn folders(&self) -> Option<Vec<Folder>> {
        let mut folders: Vec<Folder> = std::fs::read_dir(&self.dir)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.join("manifest.json").is_file())
            .filter_map(|path| {
                let name = path.file_name()?.to_str()?.to_string();
                let stamp = fingerprint(&path);
                Some(Folder { name, path, stamp })
            })
            .collect();
        folders.sort_by(|a, b| a.name.cmp(&b.name));
        Some(folders)
    }

    fn save(&self) {
        if let Ok(text) = serde_json::to_string_pretty(&*self.record.borrow()) {
            let _ = std::fs::write(&self.record_path, text);
        }
    }
}

/// Id and handle of every extension installed in the profile.
type InstalledList = Vec<(String, ICoreWebView2BrowserExtension)>;

fn installed_extensions(list: &ICoreWebView2BrowserExtensionList) -> InstalledList {
    let mut count = 0;
    let _ = unsafe { list.Count(&mut count) };
    (0..count)
        .filter_map(|index| unsafe { list.GetValueAtIndex(index) }.ok())
        .map(|extension| (extension_id(&extension), extension))
        .collect()
}

fn extension_id(extension: &ICoreWebView2BrowserExtension) -> String {
    let mut id = PWSTR::null();
    let _ = unsafe { extension.Id(&mut id) };
    ComString(id).text()
}

/// Changes whenever a file in `folder` is added, removed, resized or
/// rewritten. FNV-1a over each file's relative path, size and modified time.
///
/// Links and junctions are noted but never followed, and the walk stops
/// after `MAX_FILES` files, so a folder that links back to itself or into a
/// huge tree cannot stall the browser. Changes beyond that many files go
/// unnoticed; no real extension comes near it.
fn fingerprint(folder: &Path) -> u64 {
    const MAX_FILES: u32 = 20_000;
    const MAX_DEPTH: u32 = 64;

    fn feed(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    fn walk(root: &Path, dir: &Path, depth: u32, files_left: &mut u32, hash: &mut u64) {
        if depth > MAX_DEPTH {
            return;
        }
        let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if *files_left == 0 {
                return;
            }
            // Neither call follows a link: a linked folder is not a
            // directory here, and its metadata is the link's own.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                walk(root, &path, depth + 1, files_left, hash);
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            *files_left -= 1;
            let relative = path.strip_prefix(root).unwrap_or(&path);
            let modified = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_nanos());
            feed(hash, relative.to_string_lossy().as_bytes());
            feed(hash, &meta.len().to_le_bytes());
            feed(hash, &modified.to_le_bytes());
        }
    }
    let mut hash = 0xcbf2_9ce4_8422_2325;
    let mut files_left = MAX_FILES;
    walk(folder, folder, 0, &mut files_left, &mut hash);
    hash
}

#[cfg(test)]
mod tests {
    use super::fingerprint;

    #[test]
    fn fingerprint_follows_the_files() {
        let dir = std::env::temp_dir().join(format!("feather-fp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("manifest.json"), "{}").unwrap();
        let empty = fingerprint(&dir);
        assert_eq!(empty, fingerprint(&dir), "stable while nothing changes");

        std::fs::write(dir.join("sub").join("a.js"), "1").unwrap();
        let with_file = fingerprint(&dir);
        assert_ne!(empty, with_file, "a new file changes it");

        std::fs::write(dir.join("sub").join("a.js"), "12").unwrap();
        assert_ne!(with_file, fingerprint(&dir), "a resized file changes it");

        std::fs::remove_file(dir.join("sub").join("a.js")).unwrap();
        assert_eq!(empty, fingerprint(&dir), "removing it again restores it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fingerprint_does_not_follow_links() {
        let dir = std::env::temp_dir().join(format!("feather-fp-link-{}", std::process::id()));
        let outside = std::env::temp_dir().join(format!("feather-fp-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(dir.join("manifest.json"), "{}").unwrap();

        // A junction needs no special rights, unlike a symbolic link.
        let junction = |link: &std::path::Path, target: &std::path::Path| {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .is_ok_and(|output| output.status.success())
        };
        // One link back to the folder itself, one out to another folder.
        if !junction(&dir.join("loop"), &dir) || !junction(&dir.join("out"), &outside) {
            eprintln!("could not make a junction here; nothing checked");
            return;
        }
        let before = fingerprint(&dir);
        std::fs::write(outside.join("big.bin"), "x").unwrap();
        assert_eq!(
            before,
            fingerprint(&dir),
            "files behind a link are not read"
        );

        std::fs::remove_dir(dir.join("loop")).unwrap();
        assert_ne!(before, fingerprint(&dir), "the link itself is noticed");
        std::fs::remove_dir(dir.join("out")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
