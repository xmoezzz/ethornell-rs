//! Each embedded session can supply its own file roots.
//! The web page passes the picked game folder as
//! [`ResourceFiles`] (read in place, never copied), the consoles their game
//! directory. User data lives in memory and every change goes to
//! [`UserStore`], which the host persists. Names resolve as
//! in the Unix policy: `bgi-resource/` and `bgi-user/` select a root, a bare
//! name tries the user root and then the resource root, and components match
//! ignoring ASCII case.
use super::{PolicyMetadata, relative, user_data_alias};
use crate::archive::ArchiveSource;
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// The picked game folder.
pub trait ResourceFiles: Send + Sync {
    /// Allow the desktop font menu to list and select installed families.
    fn allow_system_fonts(&self) -> bool {
        false
    }

    /// Prefer host-indexed loose patches over archive entries.
    fn prefer_loose_resources(&self) -> bool {
        false
    }

    /// Every file below the root: `/`-separated path and byte length.
    fn list(&self) -> Vec<(String, u64)>;
    fn open(&self, path: &str) -> io::Result<Box<dyn ArchiveSource>>;
}

/// Receives changes to user data for the host to persist.
pub trait UserStore: Send + Sync {
    /// Redirect native user-file operations under the install root into
    /// this private store, including games with custom save directories.
    /// Direct resource reads always use the original resource provider.
    fn overlay_install_root(&self) -> bool {
        false
    }

    /// `None` deletes the file.
    fn persist(&self, path: &str, bytes: Option<&[u8]>);

    /// Override this to propagate storage errors to the game.
    fn try_persist(&self, path: &str, bytes: Option<&[u8]>) -> io::Result<()> {
        self.persist(path, bytes);
        Ok(())
    }

    /// Report an optional cache write separately from required save writes.
    fn persist_cache(&self, path: &str, bytes: &[u8]) -> io::Result<()> {
        self.try_persist(path, Some(bytes))
    }
}

#[cfg(hosted_files)]
struct Backend {
    resources: Arc<dyn ResourceFiles>,
    store: Arc<dyn UserStore>,
    initial_user_files: Mutex<Vec<(String, Vec<u8>)>>,
}

#[cfg(hosted_files)]
static BACKEND: std::sync::OnceLock<Backend> = std::sync::OnceLock::new();

/// Installs the roots of this page's session (first call wins);
/// `user_files` are the saves the page restored from its storage.
#[cfg(hosted_files)]
pub fn install(
    resources: Arc<dyn ResourceFiles>,
    store: Arc<dyn UserStore>,
    user_files: Vec<(String, Vec<u8>)>,
) {
    let _ = BACKEND.set(Backend {
        resources,
        store,
        initial_user_files: Mutex::new(user_files),
    });
}

const USER_FILE_LIMIT: u64 = 64 * 1024 * 1024;

fn fold(path: &str) -> String {
    path.to_ascii_lowercase()
}

/// A tree of files keyed by folded path; directories are implied by files
/// and may also exist on their own (user roots create empty ones).
#[derive(Default)]
struct Tree<F> {
    files: BTreeMap<String, (String, F)>,
    dirs: BTreeMap<String, String>,
}

impl<F> Tree<F> {
    fn insert(&mut self, path: &str, file: F) {
        let mut parent = String::new();
        let parts = path.split('/').collect::<Vec<_>>();
        for part in &parts[..parts.len() - 1] {
            if !parent.is_empty() {
                parent.push('/');
            }
            parent.push_str(part);
            self.dirs
                .entry(fold(&parent))
                .or_insert_with(|| parent.clone());
        }
        self.files.insert(fold(path), (path.to_string(), file));
    }

    fn is_dir(&self, key: &str) -> bool {
        key.is_empty() || self.dirs.contains_key(key)
    }

    /// `(relative name, is_dir)` below `dir`, sorted by folded name as the
    /// Unix walk does; `recursive` includes every depth.
    fn children(&self, dir: &str, recursive: bool) -> Vec<(String, bool)> {
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        let strip = |actual: &str| actual.get(prefix.len()..).map(str::to_string);
        let mut out = Vec::new();
        let entries = self
            .dirs
            .iter()
            .map(|(key, actual)| (key, actual, true))
            .chain(
                self.files
                    .iter()
                    .map(|(key, (actual, _))| (key, actual, false)),
            );
        for (key, actual, is_dir) in entries {
            if !key.starts_with(&prefix) || key.len() == prefix.len() {
                continue;
            }
            let rest = &key[prefix.len()..];
            if !recursive && rest.contains('/') {
                continue;
            }
            if let Some(name) = strip(actual) {
                out.push((name, is_dir));
            }
        }
        out.sort_by_key(|(name, _)| fold(name));
        out
    }
}

pub(crate) struct HostedRoots {
    resources: Arc<dyn ResourceFiles>,
    store: Arc<dyn UserStore>,
    overlay_install_root: bool,
    resource_tree: Tree<u64>,
    user_tree: Mutex<Tree<Vec<u8>>>,
}

impl std::fmt::Debug for HostedRoots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostedRoots")
    }
}

#[derive(Clone, Copy)]
enum Root {
    Resource,
    User,
}

/// A checked relative name as a folded key ("" is the root).
fn key_of(name: &str) -> io::Result<String> {
    let path = relative(name).ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))?;
    let parts = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    Ok(fold(&parts.join("/")))
}

fn not_found() -> io::Error {
    io::Error::from(io::ErrorKind::NotFound)
}

impl HostedRoots {
    fn metadata_in(&self, root: Root, key: &str) -> Option<PolicyMetadata> {
        match root {
            Root::Resource => {
                if let Some((_, len)) = self.resource_tree.files.get(key) {
                    return Some(PolicyMetadata {
                        is_dir: false,
                        len: *len,
                        readonly: true,
                    });
                }
                self.resource_tree.is_dir(key).then_some(PolicyMetadata {
                    is_dir: true,
                    len: 0,
                    readonly: true,
                })
            }
            Root::User => {
                let tree = self.user_tree.lock().ok()?;
                if let Some((_, bytes)) = tree.files.get(key) {
                    return Some(PolicyMetadata {
                        is_dir: false,
                        len: bytes.len() as u64,
                        readonly: false,
                    });
                }
                tree.is_dir(key).then_some(PolicyMetadata {
                    is_dir: true,
                    len: 0,
                    readonly: false,
                })
            }
        }
    }

    fn read_in(&self, root: Root, key: &str, limit: u64) -> io::Result<Vec<u8>> {
        let budget = || io::Error::new(io::ErrorKind::InvalidData, "file budget exceeded");
        match root {
            Root::Resource => {
                let (actual, len) = self.resource_tree.files.get(key).ok_or_else(not_found)?;
                if *len > limit {
                    return Err(budget());
                }
                let mut bytes = Vec::new();
                self.resources
                    .open(actual)?
                    .take(limit.saturating_add(1))
                    .read_to_end(&mut bytes)?;
                if bytes.len() as u64 > limit {
                    return Err(budget());
                }
                Ok(bytes)
            }
            Root::User => {
                let tree = self
                    .user_tree
                    .lock()
                    .map_err(|_| io::Error::other("user tree"))?;
                let (_, bytes) = tree.files.get(key).ok_or_else(not_found)?;
                if bytes.len() as u64 > limit {
                    return Err(budget());
                }
                Ok(bytes.clone())
            }
        }
    }

    /// The user-root name for a write: never the resource root, and with
    /// its parent directory present (created when `create`).
    fn user_path(&self, name: &str) -> String {
        let path = user_data_alias(name);
        if self.overlay_install_root && let Some(rest) = path.strip_prefix("bgi-resource/") {
            return format!("bgi-user/{rest}");
        }
        path
    }

    fn user_target(&self, name: &str, create: bool) -> io::Result<(String, String)> {
        let normalized = self.user_path(name);
        if normalized.starts_with("bgi-resource/") {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let rest = normalized.strip_prefix("bgi-user/").unwrap_or(&normalized);
        let key = key_of(rest)?;
        if key.is_empty() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let mut tree = self
            .user_tree
            .lock()
            .map_err(|_| io::Error::other("user tree"))?;
        // Keep the spelling of existing components; new ones as given.
        let given = rest.replace('\\', "/");
        let parts = given
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect::<Vec<_>>();
        let leaf_of = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
        let mut actual = Vec::new();
        let mut prefix = String::new();
        for (index, part) in parts.iter().enumerate() {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(&fold(part));
            if index + 1 == parts.len() {
                let existing = tree
                    .files
                    .get(&prefix)
                    .map(|(path, _)| path)
                    .or(tree.dirs.get(&prefix));
                actual.push(existing.map_or_else(|| part.to_string(), |path| leaf_of(path)));
            } else if let Some(dir) = tree.dirs.get(&prefix) {
                actual.push(leaf_of(dir));
            } else if create {
                actual.push(part.to_string());
                tree.dirs.insert(prefix.clone(), actual.join("/"));
            } else {
                return Err(not_found());
            }
        }
        Ok((key, actual.join("/")))
    }

    fn walk(&self, root: Root, dir: &str, recursive: bool) -> io::Result<Vec<(String, bool)>> {
        match root {
            Root::Resource => {
                if !self.resource_tree.is_dir(dir) {
                    return Err(not_found());
                }
                Ok(self.resource_tree.children(dir, recursive))
            }
            Root::User => {
                let tree = self
                    .user_tree
                    .lock()
                    .map_err(|_| io::Error::other("user tree"))?;
                if !tree.is_dir(dir) {
                    return Err(not_found());
                }
                Ok(tree.children(dir, recursive))
            }
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct VirtualPolicy {
    pub resource: std::path::PathBuf,
    pub user: std::path::PathBuf,
    hosted: Arc<HostedRoots>,
}

impl VirtualPolicy {
    #[cfg(hosted_files)]
    pub fn new(resource: &Path, user: &Path) -> io::Result<Self> {
        let backend = BACKEND.get().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "host_policy:101:0 no hosted file roots",
            )
        })?;
        let files = std::mem::take(&mut *backend.initial_user_files.lock().unwrap());
        Self::from_storage(resource, user, backend.resources.clone(), backend.store.clone(), files)
    }

    pub(crate) fn from_storage(
        resource: &Path,
        user: &Path,
        resources: Arc<dyn ResourceFiles>,
        store: Arc<dyn UserStore>,
        initial: Vec<(String, Vec<u8>)>,
    ) -> io::Result<Self> {
        let mut resource_tree = Tree::default();
        for (path, len) in resources.list() {
            if key_of(&path).is_ok() {
                resource_tree.insert(&path, len);
            }
        }
        let mut user_tree = Tree::default();
        for (path, bytes) in initial {
            if key_of(&path).is_ok() {
                user_tree.insert(&path, bytes);
            }
        }
        Ok(Self {
            resource: resource.to_path_buf(),
            user: user.to_path_buf(),
            hosted: Arc::new(HostedRoots {
                overlay_install_root: store.overlay_install_root(),
                resources,
                store,
                resource_tree,
                user_tree: Mutex::new(user_tree),
            }),
        })
    }
    #[cfg(hosted_files)]
    pub fn lock_writer(&self) -> io::Result<()> {
        Ok(())
    }
    pub fn validate_resource_tree(&self) -> io::Result<()> {
        Ok(())
    }
    pub fn open_manager_with_encoding(
        &self,
        encoding: &'static encoding_rs::Encoding,
    ) -> crate::core::Result<crate::archive::ResourceManager> {
        use std::io::{Seek, SeekFrom};
        let mut files = Vec::new();
        for (actual, len) in self.hosted.resource_tree.files.values() {
            if *len < 12 {
                continue;
            }
            let mut source = self.hosted.resources.open(actual)?;
            let mut header = [0u8; 12];
            source.read_exact(&mut header)?;
            if crate::archive::detect_archive_format_from_bytes(&header)
                == crate::archive::ArchiveFormat::Unknown
            {
                continue;
            }
            source.seek(SeekFrom::Start(0))?;
            files.push((self.resource.join(actual), source));
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        crate::archive::ResourceManager::from_authorized_sources_with_encoding(
            self.resource.clone(),
            files,
            crate::archive::ResourceBudget::android(),
            encoding,
        )
    }
    pub fn read_resource(&self, name: &str, limit: u64) -> io::Result<Vec<u8>> {
        let normalized = name.replace('\\', "/");
        if normalized.starts_with("bgi-user/") {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let key = key_of(
            normalized
                .strip_prefix("bgi-resource/")
                .unwrap_or(&normalized),
        )?;
        self.hosted.read_in(Root::Resource, &key, limit)
    }
    pub fn metadata(&self, name: &str) -> Option<PolicyMetadata> {
        let normalized = name.replace('\\', "/");
        if let Some(rest) = normalized.strip_prefix("bgi-user/") {
            return self.hosted.metadata_in(Root::User, &key_of(rest).ok()?);
        }
        if let Some(rest) = normalized.strip_prefix("bgi-resource/") {
            return self.hosted.metadata_in(Root::Resource, &key_of(rest).ok()?);
        }
        let key = key_of(&normalized).ok()?;
        self.hosted
            .metadata_in(Root::User, &key)
            .or_else(|| self.hosted.metadata_in(Root::Resource, &key))
    }
    pub(super) fn allow_system_fonts(&self) -> bool {
        self.hosted.resources.allow_system_fonts()
    }

    pub(super) fn patch_name(&self, name: &str) -> Option<String> {
        if !self.hosted.resources.prefer_loose_resources() {
            return None;
        }
        let key = key_of(name).ok()?;
        // Save aliases stay private. Do not interpret a nested namespace
        // as a second root when passing the result to read_loose.
        if key.is_empty() || key.starts_with("bgi-") || key == "bgi.gdb"
            || key == "bgi.edb" || key == "userdata" || key.starts_with("userdata/")
        {
            return None;
        }
        Some(key)
    }

    pub(crate) fn user_path(&self, name: &str) -> String {
        // Bare resource names read the overlay first, then the installation.
        // All mutations still go through HostedRoots::user_target.
        if let Some(rest) = name.replace('\\', "/").strip_prefix("bgi-resource/")
            && let Some(key) = self.patch_name(rest)
        {
            return key;
        }
        self.hosted.user_path(name)
    }

    pub fn user_metadata(&self, name: &str) -> Option<PolicyMetadata> {
        self.metadata(&self.user_path(name))
    }
    pub fn enumerate_user(
        &self,
        pattern: &str,
        recursive: bool,
        max_count: usize,
        directories: bool,
    ) -> io::Result<Vec<String>> {
        // native_enumeration_pattern scopes archive discovery to the install
        // tree. A bare name here walks only the private tree, unlike read_loose.
        let scoped = if !directories && pattern.to_ascii_lowercase().ends_with(".arc") {
            user_data_alias(pattern)
        } else {
            self.hosted.user_path(pattern)
        };
        self.enumerate(&scoped, recursive, max_count, directories)
    }
    pub fn read_loose(&self, name: &str) -> io::Result<Vec<u8>> {
        let normalized = name.replace('\\', "/");
        if let Some(rest) = normalized.strip_prefix("bgi-resource/") {
            return self
                .hosted
                .read_in(Root::Resource, &key_of(rest)?, 256 * 1024 * 1024);
        }
        if let Some(rest) = normalized.strip_prefix("bgi-user/") {
            return self
                .hosted
                .read_in(Root::User, &key_of(rest)?, USER_FILE_LIMIT);
        }
        let key = key_of(&normalized)?;
        match self.hosted.read_in(Root::User, &key, USER_FILE_LIMIT) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.hosted.read_in(Root::Resource, &key, 256 * 1024 * 1024)
            }
            other => other,
        }
    }
    pub fn enumerate(
        &self,
        pattern: &str,
        recursive: bool,
        max_count: usize,
        directories: bool,
    ) -> io::Result<Vec<String>> {
        let normalized = pattern.replace('\\', "/");
        let (root, name) = if let Some(name) = normalized.strip_prefix("bgi-resource/") {
            (Root::Resource, name)
        } else {
            (
                Root::User,
                normalized.strip_prefix("bgi-user/").unwrap_or(&normalized),
            )
        };
        let path =
            relative(name).ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))?;
        let parent = path.parent().unwrap_or(Path::new(""));
        let wildcard = path.file_name().and_then(|p| p.to_str()).unwrap_or("*");
        let dir = key_of(&parent.to_string_lossy())?;
        let limit = if max_count == 0 {
            10_000
        } else {
            max_count.clamp(1, 10_000)
        };
        Ok(self
            .hosted
            .walk(root, &dir, recursive)?
            .into_iter()
            .filter(|(name, is_dir)| {
                let leaf = name.rsplit('/').next().unwrap_or(name);
                *is_dir == directories
                    && !fold(leaf).starts_with(".ethornell-")
                    && crate::runtime::windows_wildcard_matches(wildcard, leaf)
            })
            .take(limit)
            .map(|(name, _)| name.replace('/', "\\"))
            .collect())
    }
    pub fn create_directory(&self, name: &str) -> io::Result<()> {
        let (key, actual) = self.hosted.user_target(name, false)?;
        let mut tree = self
            .hosted
            .user_tree
            .lock()
            .map_err(|_| io::Error::other("user tree"))?;
        if tree.files.contains_key(&key) || tree.dirs.contains_key(&key) {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        tree.dirs.insert(key, actual);
        Ok(())
    }
    pub fn probe_writable(&self, name: &str) -> io::Result<()> {
        let normalized = self.hosted.user_path(name);
        if normalized.starts_with("bgi-resource/") {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let key = key_of(normalized.strip_prefix("bgi-user/").unwrap_or(&normalized))?;
        let tree = self
            .hosted
            .user_tree
            .lock()
            .map_err(|_| io::Error::other("user tree"))?;
        // Directories are virtual in this backend. A missing chain can be
        // created and removed exactly when no component is an existing file.
        if Path::new(&key)
            .ancestors()
            .filter_map(Path::to_str)
            .any(|part| tree.files.contains_key(part))
        {
            return Err(io::Error::from(io::ErrorKind::NotADirectory));
        }
        Ok(())
    }
    pub fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let (from_key, from_actual) = self.hosted.user_target(from, false)?;
        let (to_key, to_actual) = self.hosted.user_target(to, true)?;
        let mut tree = self
            .hosted
            .user_tree
            .lock()
            .map_err(|_| io::Error::other("user tree"))?;
        let (_, bytes) = tree.files.get(&from_key).ok_or_else(not_found)?;
        if from_key == to_key {
            return Ok(());
        }
        self.hosted.store.try_persist(&to_actual, Some(bytes))?;
        self.hosted.store.try_persist(&from_actual, None)?;
        let (_, bytes) = tree.files.remove(&from_key).unwrap();
        tree.files.insert(to_key, (to_actual, bytes));
        Ok(())
    }
    pub fn delete(&self, name: &str) -> io::Result<()> {
        let (key, actual) = self.hosted.user_target(name, false)?;
        let mut tree = self
            .hosted
            .user_tree
            .lock()
            .map_err(|_| io::Error::other("user tree"))?;
        if !tree.files.contains_key(&key) {
            return Err(not_found());
        }
        self.hosted.store.try_persist(&actual, None)?;
        tree.files.remove(&key);
        Ok(())
    }
    pub fn read_user(&self, name: &str) -> io::Result<Vec<u8>> {
        let (key, _) = self.hosted.user_target(name, false)?;
        self.hosted.read_in(Root::User, &key, USER_FILE_LIMIT)
    }
    pub fn atomic_write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.write_user_file(name, bytes, |store, path| {
            store.try_persist(path, Some(bytes))
        })
    }

    pub(crate) fn write_profile_cache(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.write_user_file(name, bytes, |store, path| store.persist_cache(path, bytes))
    }

    fn write_user_file(
        &self,
        name: &str,
        bytes: &[u8],
        persist: impl FnOnce(&dyn UserStore, &str) -> io::Result<()>,
    ) -> io::Result<()> {
        if bytes.len() as u64 > USER_FILE_LIMIT {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "save too large"));
        }
        let (key, actual) = self.hosted.user_target(name, true)?;
        let mut tree = self
            .hosted
            .user_tree
            .lock()
            .map_err(|_| io::Error::other("user tree"))?;
        if tree.dirs.contains_key(&key) {
            return Err(io::Error::from(io::ErrorKind::IsADirectory));
        }
        persist(self.hosted.store.as_ref(), &actual)?;
        tree.files.insert(key, (actual, bytes.to_vec()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Files(bool);
    impl ResourceFiles for Files {
        fn allow_system_fonts(&self) -> bool {
            self.0
        }

        fn prefer_loose_resources(&self) -> bool {
            self.0
        }

        fn list(&self) -> Vec<(String, u64)> {
            vec![
                ("Custom/slot".to_owned(), 4),
                ("Archive/data00001.arc".to_owned(), 128),
                ("UserData/original.arc".to_owned(), 16),
            ]
        }

        fn open(&self, _: &str) -> io::Result<Box<dyn ArchiveSource>> {
            unreachable!("the save overlay must never open a game file")
        }
    }

    impl UserStore for Files {
        fn overlay_install_root(&self) -> bool {
            self.0
        }

        fn persist(&self, path: &str, bytes: Option<&[u8]>) {
            assert_eq!(path, "Custom/slot");
            assert_eq!(bytes, Some(&b"private"[..]));
        }
    }

    #[test]
    fn installed_archive_discovery_survives_the_private_overlay() {
        use crate::runtime::user_files::native_enumeration_pattern;
        let files = Arc::new(Files(true));
        let policy = VirtualPolicy::from_storage(
            Path::new("game"),
            Path::new("user"),
            files.clone(),
            files,
            vec![("Archive/private.arc".into(), vec![]), ("UserData/save.arc".into(), vec![])],
        )
        .unwrap();
        let list = |pattern| {
            policy.enumerate_user(&native_enumeration_pattern(pattern), false, 0, false)
        };
        assert_eq!(list(r"Archive\data0????.arc").unwrap(), ["data00001.arc"]);
        assert_eq!(list(r"bgi-resource\ARCHIVE\*.ARC").unwrap(), ["data00001.arc"]);
        assert_eq!(list(r"bgi-user\Archive\*.arc").unwrap(), ["private.arc"]);
        assert_eq!(list(r"UserData\*.arc").unwrap(), ["save.arc"]);
        assert!(list(r"..\*.arc").is_err());
    }

    #[test]
    fn embedded_desktop_opt_in_is_scoped_and_keeps_save_aliases_private() {
        use super::super::{SessionPolicy, scope, system_fonts_allowed};
        for enabled in [false, true] {
            let files = Arc::new(Files(enabled));
            let policy = VirtualPolicy::from_storage(
                Path::new("game"),
                Path::new("user"),
                files.clone(),
                files,
                vec![("Custom/other".into(), b"override".to_vec())],
            )
            .unwrap();
            let session = SessionPolicy::Injected(policy);
            scope(&session, || {
                assert_eq!(system_fonts_allowed(), enabled);
                assert_eq!(session.patch_size(r"CUSTOM\Slot"), enabled.then_some(4));
                assert_eq!(session.patch_bytes("custom/OTHER"), enabled.then(|| b"override".to_vec()));
                for name in ["../slot", "UserData/slot.sud", "BGI.gdb", "bgi-user/x", "/x"] {
                    assert!(session.patch_name(name).is_none());
                }
                if enabled {
                    let read = session.user_path(r"bgi-resource\CUSTOM\SLot");
                    assert_eq!(session.metadata(&read).unwrap().len, 4);
                    assert_eq!(session.user_path("bgi-resource/UserData/x"), "bgi-user/UserData/x");
                }
            });
        }
    }

    #[test]
    fn embedded_optional_overlay_keeps_installed_resources_separate() {
        let policy = |enabled| {
            let files = Arc::new(Files(enabled));
            VirtualPolicy::from_storage(
                Path::new("game"),
                Path::new("user"),
                files.clone(),
                files,
                Vec::new(),
            )
            .unwrap()
        };
        let path = "bgi-resource/Custom/slot";
        let overlay = policy(true);
        let normal = policy(false);
        overlay.atomic_write(path, b"private").unwrap();
        assert_eq!(overlay.read_user(path).unwrap(), b"private");
        assert_eq!(overlay.read_loose(&overlay.user_path(path)).unwrap(), b"private");
        assert_eq!(overlay.metadata(path).unwrap().len, 4);
        assert_eq!(overlay.user_metadata(path).unwrap().len, 7);
        assert!(overlay.atomic_write("bgi-resource/../slot", b"x").is_err());
        assert!(normal.atomic_write(path, b"private").is_err());
        assert!(normal.read_user("Custom/slot").is_err());
    }
}
