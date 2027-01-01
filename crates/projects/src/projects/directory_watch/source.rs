//! Notify supplies untrusted event hints, never paths to read or mutate.
use super::{
    super::{BUILD_CACHE_DIR, PluginFileState, logs::log_kind, server_core::is_jar},
    HoconChanges,
    native::{Hint, Signal},
};
use notify::{
    Config, ErrorKind, Event, EventKind, RecommendedWatcher, RecursiveMode, WatchPathConfig,
    Watcher,
    event::{AccessKind, AccessMode, CreateKind, EventKindMask, ModifyKind, RemoveKind},
};
use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    io,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(super) const NAMES: EventKindMask = EventKindMask::CREATE
    .union(EventKindMask::REMOVE)
    .union(EventKindMask::MODIFY_NAME);
#[cfg(any(windows, target_os = "macos"))]
pub(super) const CONTENT: EventKindMask = NAMES
    .union(EventKindMask::MODIFY_META)
    .union(EventKindMask::ACCESS_CLOSE)
    .union(EventKindMask::MODIFY_DATA);
#[cfg(target_os = "linux")]
pub(super) const CLOSE_WRITE: EventKindMask = NAMES
    .union(EventKindMask::MODIFY_META)
    .union(EventKindMask::ACCESS_CLOSE);

#[derive(Clone, Debug)]
pub(super) enum Role {
    Ancestor(OsString),
    LogsRoot,
    Logs,
    #[cfg(target_os = "linux")]
    BuildRoot,
    #[cfg(target_os = "linux")]
    BuildPlugins,
    #[cfg(target_os = "linux")]
    Nested,
    #[cfg(target_os = "linux")]
    RootContent,
    #[cfg(target_os = "linux")]
    PluginContent,
    #[cfg(target_os = "linux")]
    HoconContent,
    #[cfg(any(windows, target_os = "macos"))]
    BuildTree,
}

fn same_name(a: &OsStr, b: &OsStr) -> bool {
    #[cfg(not(windows))]
    {
        a == b
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
        let a: Vec<_> = a.encode_wide().collect();
        let b: Vec<_> = b.encode_wide().collect();
        let (Ok(a_len), Ok(b_len)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
            return false;
        };
        // SAFETY: explicit UTF-16 lengths, buffers remain live for the call.
        unsafe { CompareStringOrdinal(a.as_ptr(), a_len, b.as_ptr(), b_len, 1) == CSTR_EQUAL }
    }
}
fn namespace(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
    )
}
#[cfg(target_os = "linux")]
fn folder_or_unknown(kind: EventKind) -> bool {
    // Rename kinds do not preserve IN_ISDIR; the registry and worker handle
    // the unknown target separately, without stat in the callback.
    matches!(kind, EventKind::Create(k) if k != CreateKind::File)
        || matches!(kind, EventKind::Remove(k) if k != RemoveKind::File)
}
fn definitely_folder(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(CreateKind::Folder) | EventKind::Remove(RemoveKind::Folder)
    )
}
fn modified(kind: EventKind) -> bool {
    matches!(kind, EventKind::Modify(k) if !matches!(k, ModifyKind::Name(_)))
        || matches!(
            kind,
            EventKind::Access(AccessKind::Close(AccessMode::Write))
        )
}
fn hint(dirty: bool, rearm: bool, artifacts: bool) -> Hint {
    Hint {
        dirty,
        rearm,
        artifacts,
        failure: false,
    }
}
impl Role {
    fn recursive(&self) -> bool {
        #[cfg(any(windows, target_os = "macos"))]
        {
            matches!(self, Self::BuildTree)
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            false
        }
    }
    fn classify(&self, relative: &Path, kind: EventKind) -> Hint {
        let mut parts = relative.components();
        let Some(Component::Normal(first)) = parts.next() else {
            if !relative.as_os_str().is_empty() {
                return Hint::FULL;
            }
            // FSEvents can report coalesced metadata on the watched directory.
            // Its explicit RootChanged and rescan flags are handled separately.
            // Ordinary metadata may refresh a snapshot, but not rebuild a stream.
            #[cfg(target_os = "macos")]
            if modified(kind) && matches!(self, Self::BuildTree | Self::LogsRoot | Self::Logs) {
                return hint(true, false, false);
            }
            // Self removal/move/attrs can invalidate the registered path.
            if !namespace(kind) && !modified(kind) {
                return Hint::default();
            }
            #[cfg(target_os = "linux")]
            if matches!(self, Self::Nested) {
                return hint(true, true, false);
            }
            return Hint::FULL;
        };
        let second = parts.next();
        if !self.recursive() && second.is_some() {
            return Hint::FULL;
        }
        let names = namespace(kind);
        let writes = modified(kind);
        let named = |n: &str| same_name(first, OsStr::new(n));
        match self {
            Self::Ancestor(expected) => {
                #[cfg(not(target_os = "macos"))]
                let found = same_name(expected, first) && (names || writes);
                // On macOS this ancestor is monitored only while the intended
                // path is inaccessible. Namespace changes on a case/normalization
                // alias can restore it, so do not insist on exact name spelling.
                #[cfg(target_os = "macos")]
                let found = names || (writes && first.eq_ignore_ascii_case(expected));
                hint(found, found, found)
            }
            Self::LogsRoot => {
                #[cfg(not(target_os = "macos"))]
                let found = named("logs") && (names || writes);
                #[cfg(target_os = "macos")]
                let found = first.eq_ignore_ascii_case("logs") && (names || writes);
                hint(found, found, found)
            }
            Self::Logs => hint(
                (names || writes) && log_kind(&Path::new("logs").join(first)).is_some(),
                false,
                false,
            ),
            #[cfg(target_os = "linux")]
            Self::BuildRoot | Self::RootContent => {
                if named(BUILD_CACHE_DIR) {
                    return Hint::default();
                }
                let plugin = named("plugins") && (names || writes);
                let jar = !definitely_folder(kind) && is_jar(Path::new(first)) && (names || writes);
                let patch_override = named(super::super::paperclip::OVERRIDE) && names;
                let tree = matches!(self, Self::BuildRoot) && names;
                hint(
                    tree || jar || plugin || patch_override,
                    plugin || (tree && folder_or_unknown(kind)),
                    jar || plugin || patch_override,
                )
            }
            #[cfg(target_os = "linux")]
            Self::BuildPlugins | Self::PluginContent => {
                let jar = !definitely_folder(kind)
                    && PluginFileState::from_path(Path::new(first)).is_some()
                    && (names || writes);
                let tree = matches!(self, Self::BuildPlugins) && names;
                hint(tree || jar, tree && folder_or_unknown(kind), jar)
            }
            #[cfg(target_os = "linux")]
            Self::Nested => hint(names, names && folder_or_unknown(kind), false),
            #[cfg(target_os = "linux")]
            Self::HoconContent => Hint::default(),
            #[cfg(any(windows, target_os = "macos"))]
            Self::BuildTree => {
                if named(BUILD_CACHE_DIR) {
                    return Hint::default();
                }
                #[cfg(windows)]
                let plugins = named("plugins");
                // Conservative on a case-sensitive APFS volume too: a
                // differently cased directory can at most trigger a refresh.
                #[cfg(target_os = "macos")]
                let plugins = first.eq_ignore_ascii_case("plugins");
                let artifacts = match second {
                    None => {
                        ((plugins || first.eq_ignore_ascii_case(super::super::paperclip::OVERRIDE))
                            && names)
                            || (!definitely_folder(kind)
                                && is_jar(Path::new(first))
                                && (names || writes))
                    }
                    Some(Component::Normal(name)) if plugins && parts.next().is_none() => {
                        !definitely_folder(kind)
                            && PluginFileState::from_path(Path::new(name)).is_some()
                            && (names || writes)
                    }
                    _ => false,
                };
                // Recursive kernel coverage already includes new ordinary directories.
                // FILE_ACTION_MODIFIED is not a namespace event, even with kind Any.
                hint(names || artifacts, false, artifacts)
            }
        }
    }
}

struct Registration {
    path: PathBuf,
    role: Role,
    relative: Option<Arc<PathBuf>>,
}
#[derive(Default)]
struct Registry {
    hocon_inputs: bool,
    script_inputs: bool,
    records: Vec<Registration>,
    by_path: HashMap<PathBuf, usize>,
    known_directories: HashSet<Arc<PathBuf>>,
    #[cfg(target_os = "linux")]
    hocon_parents: HashSet<PathBuf>,
}
impl Registry {
    fn add(&mut self, path: PathBuf, role: Role, relative: Option<PathBuf>) -> io::Result<u64> {
        let id = self.records.len();
        if self.by_path.contains_key(&path) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.by_path.insert(path.clone(), id);
        let relative = relative.map(Arc::new);
        if let Some(relative) = &relative {
            self.known_directories.insert(relative.clone());
        }
        self.records.push(Registration {
            path,
            role,
            relative,
        });
        Ok(id as u64)
    }
    fn find(&self, path: &Path, user_data: Option<u64>) -> Option<&Registration> {
        let known = user_data
            .and_then(|id| usize::try_from(id).ok())
            .and_then(|id| self.records.get(id));
        let mut entries = known
            .into_iter()
            .chain(self.by_path.get(path).and_then(|id| self.records.get(*id)))
            .chain(
                path.parent()
                    .and_then(|parent| self.by_path.get(parent))
                    .and_then(|id| self.records.get(*id)),
            );
        entries.find(|reg| {
            path.strip_prefix(&reg.path)
                .is_ok_and(|rel| reg.role.recursive() || rel.components().count() <= 1)
        })
    }

    fn hocon_hint(
        &self,
        registration: &Registration,
        relative: &Path,
        kind: EventKind,
        _path_index: usize,
        hint: &mut Hint,
        changes: &mut HoconChanges,
    ) {
        if !namespace(kind) && !modified(kind) {
            return;
        }
        #[cfg(target_os = "linux")]
        let base = registration.relative.as_deref().map(PathBuf::as_path);
        #[cfg(any(windows, target_os = "macos"))]
        let base = matches!(registration.role, Role::BuildTree).then_some(Path::new(""));
        let Some(base) = base else { return };
        if base
            .components()
            .next()
            .or_else(|| relative.components().next())
            .is_some_and(|c| crate::projects::is_build_cache_name(c.as_os_str()))
        {
            return;
        }
        #[cfg(windows)]
        if self.script_inputs
            && modified(kind)
            && crate::projects::document_index::is_skript_tree_hint(&base.join(relative))
        {
            // Extended Notify reports FILE_ACTION_MODIFIED as Modify::Any.
            // This may hide/unhide a whole directory. Forward the prefix;
            // inventory, not this event, decides which script paths exist.
            changes.add(base.join(relative));
        }
        if !definitely_folder(kind) && indexed_path(base, relative, self.script_inputs) {
            changes.add(base.join(relative));
            #[cfg(target_os = "linux")]
            if matches!(registration.role, Role::Nested) && namespace(kind) {
                use notify::event::RenameMode;
                let removal = matches!(
                    kind,
                    EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From))
                ) || matches!(
                    kind,
                    EventKind::Modify(ModifyKind::Name(RenameMode::Both))
                ) && _path_index == 0;
                // Первый или потенциально последний .conf: обновить подписки.
                // Адрес файла сохраняется для индекса.
                if removal || !self.hocon_parents.contains(base) {
                    hint.rearm = true;
                }
            }
        } else if self.hocon_inputs
            && !definitely_folder(kind)
            && matches!(
                crate::project_files::FileKind::from_path(relative),
                crate::project_files::FileKind::Json | crate::project_files::FileKind::Properties
            )
        {
            // Отмечаем только событие на уже установленной подписке. Не
            // добавляем JSON-каталоги к Linux-инвентарю и не переустанавливаем watch.
            changes.add(base.join(relative));
        } else if definitely_folder(kind)
            || hint.rearm
            || relative.as_os_str().is_empty() && hint.dirty
            || matches!(kind, EventKind::Modify(ModifyKind::Name(_)))
                && registration.role.recursive()
        {
            *changes = HoconChanges::Rescan;
        }
    }

    #[cfg(test)]
    fn classify(&self, event: Event) -> (Hint, Vec<PathBuf>) {
        let (hint, renames, _) = self.classify_event(event);
        (hint, renames)
    }

    fn classify_event(&self, event: Event) -> (Hint, Vec<PathBuf>, HoconChanges) {
        use notify::event::RenameMode;
        let full = || (Hint::FULL, Vec::new(), HoconChanges::Rescan);
        if event.need_rescan()
            || matches!(event.kind, EventKind::Any | EventKind::Other)
            || event.paths.is_empty()
            || event.paths.len() > 64
            || matches!(
                event.kind,
                EventKind::Modify(ModifyKind::Name(RenameMode::Both))
            ) && event.paths.len() != 2
        {
            return full();
        }
        #[cfg(target_os = "macos")]
        if matches!(event.info(), Some("root changed" | "mount")) {
            return full();
        }
        let mut result = Hint::default();
        let mut renames = Vec::new();
        let mut changes = HoconChanges::None;
        // Both sides of a rename may refer to different explicitly registered
        // parents. user_data is preferred, path lookup handles the other side.
        for (index, path) in event.paths.iter().enumerate() {
            let Some(registration) = self.find(path, event.user_data()) else {
                return full();
            };
            let Ok(relative) = path.strip_prefix(&registration.path) else {
                return full();
            };
            if relative
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
            {
                return full();
            }
            let mut hint = registration.role.classify(relative, event.kind);
            if hint.dirty
                && !hint.rearm
                && let Some(base) = &registration.relative
                && let EventKind::Modify(ModifyKind::Name(mode)) = event.kind
                && !relative.as_os_str().is_empty()
            {
                let candidate = base.join(relative);
                if self.known_directories.contains(&candidate) {
                    hint.rearm = true;
                } else if !(mode == RenameMode::From || mode == RenameMode::Both && index == 0) {
                    // The basename came from an event, but its parent comes
                    // from our pinned traversal. Worker verifies nofollow type.
                    renames.push(candidate);
                }
            }
            self.hocon_hint(
                registration,
                relative,
                event.kind,
                index,
                &mut hint,
                &mut changes,
            );
            result.merge(hint);
        }
        (result, renames, changes)
    }
}

pub(super) fn indexed_path(base: &Path, path: &Path, scripts: bool) -> bool {
    use crate::project_files::FileKind;
    FileKind::from_path(path) == FileKind::Hocon
        || scripts
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("sk"))
            && crate::projects::document_index::is_enabled_skript(&base.join(path))
}

pub(super) struct Source {
    watcher: RecommendedWatcher,
    registry: Arc<Mutex<Registry>>,
    signal: Signal,
}
impl Source {
    pub fn new(signal: Signal, mask: EventKindMask) -> io::Result<Self> {
        let registry = Arc::new(Mutex::new(Registry {
            script_inputs: signal.script_inputs(),
            ..Registry::default()
        }));
        let callbacks = registry.clone();
        let callback_signal = signal.clone();
        let config = Config::default()
            .with_follow_symlinks(false)
            .with_event_kinds(mask);
        // Extended mode has no legacy fallback. It obtains file kind from
        // kernel data, rather than doing metadata() on a reported path.
        #[cfg(windows)]
        let config = config.with_windows_extended_information(true);
        let watcher = match RecommendedWatcher::new(
            move |event: notify::Result<Event>| {
                let (hint, renames, changes) =
                    event.map_or((Hint::FAILED, Vec::new(), HoconChanges::Rescan), |event| {
                        let mut registry = callbacks.lock().unwrap();
                        registry.hocon_inputs = callback_signal.hocon_inputs();
                        registry.classify_event(event)
                    });
                callback_signal.queue(hint, renames, changes);
            },
            config,
        ) {
            Ok(watcher) => watcher,
            Err(error) => {
                signal.close();
                return Err(io_error(error));
            }
        };
        Ok(Self {
            watcher,
            registry,
            signal,
        })
    }
    #[cfg(target_os = "linux")]
    pub fn hocon_parent(&mut self, relative: &Path) {
        self.registry
            .lock()
            .unwrap()
            .hocon_parents
            .insert(relative.to_owned());
    }
    #[cfg(target_os = "linux")]
    pub fn script_inputs(&self) -> bool {
        self.signal.script_inputs()
    }
    #[cfg(target_os = "linux")]
    pub fn current(&self) -> bool {
        self.signal.current()
    }
    pub fn register(
        &mut self,
        path: PathBuf,
        role: Role,
        dereference: bool,
        relative: Option<PathBuf>,
    ) -> io::Result<()> {
        if !self.signal.current() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let mode = if role.recursive() {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        // Registration is synchronous and may deliver callbacks. Never hold
        // the registry lock across the backend call.
        let id = self
            .registry
            .lock()
            .unwrap()
            .add(path.clone(), role, relative)?;
        self.watcher
            .watch_with(
                &path,
                WatchPathConfig::new(mode)
                    .with_dereference_symlinks(dereference)
                    .with_user_data(id),
            )
            .map_err(io_error)
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        self.signal.close();
    }
}

fn io_error(error: notify::Error) -> io::Error {
    match error.kind {
        ErrorKind::Io(error) => error,
        ErrorKind::PathNotFound => io::ErrorKind::NotFound.into(),
        ErrorKind::MaxFilesWatch => io::ErrorKind::FileTooLarge.into(),
        ErrorKind::InvalidConfig(_) => io::ErrorKind::Unsupported.into(),
        _ => io::Error::other(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{Flag, RenameMode};
    #[test]
    fn ordinary_plugin_directories_and_nested_files_do_not_require_artifact_inspection() {
        #[cfg(target_os = "linux")]
        let (role, prefix) = (Role::BuildPlugins, Path::new(""));
        #[cfg(any(windows, target_os = "macos"))]
        let (role, prefix) = (Role::BuildTree, Path::new("plugins"));
        for name in [".paper-remapped", ".ordinary", "Alpha"] {
            let event = role.classify(&prefix.join(name), EventKind::Create(CreateKind::Folder));
            assert!(event.dirty && !event.artifacts && !event.failure);
        }
        let jar = role.classify(
            &prefix.join("alpha.jar"),
            EventKind::Create(CreateKind::File),
        );
        assert!(jar.dirty && jar.artifacts && !jar.failure);

        // These are the ordinary child-name cases whose native integration
        // tests allow coalesced conservative artifact-refresh hints.
        #[cfg(target_os = "linux")]
        let (nested, paths) = (
            Role::Nested,
            ["new.yml", "added.yml", "renamed.yml", "config.yml"],
        );
        #[cfg(any(windows, target_os = "macos"))]
        let (nested, paths) = (
            Role::BuildTree,
            [
                "plugins/Alpha/new.yml",
                "world/region/added.yml",
                "world/region/renamed.yml",
                "plugins/Alpha/config.yml",
            ],
        );
        for (path, kind) in paths.into_iter().zip([
            EventKind::Create(CreateKind::File),
            EventKind::Create(CreateKind::File),
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            EventKind::Remove(RemoveKind::File),
        ]) {
            let event = nested.classify(Path::new(path), kind);
            assert!(event.dirty && !event.artifacts && !event.failure);
        }
    }

    #[test]
    fn legacy_launcher_override_namespace_changes_refresh_artifacts() {
        #[cfg(target_os = "linux")]
        let role = Role::BuildRoot;
        #[cfg(any(windows, target_os = "macos"))]
        let role = Role::BuildTree;
        for kind in [
            EventKind::Create(CreateKind::File),
            EventKind::Remove(RemoveKind::File),
        ] {
            let hint = role.classify(Path::new("paperclip.properties"), kind);
            assert!(hint.dirty && hint.artifacts);
        }
    }

    #[test]
    fn lost_or_unowned_details_are_conservative() {
        let registry = Registry::default();
        assert_eq!(
            registry
                .classify(Event::new(EventKind::Other).set_flag(Flag::Rescan))
                .0,
            Hint::FULL
        );
        assert_eq!(
            registry
                .classify(
                    Event::new(EventKind::Create(CreateKind::File))
                        .add_path(PathBuf::from("unknown"))
                )
                .0,
            Hint::FULL
        );
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn paired_rename_classifies_both_pinned_aliases() {
        let mut registry = Registry::default();
        let parent = PathBuf::from("/proc/self/fd/10");
        let nested = PathBuf::from("/proc/self/fd/11");
        let id = registry
            .add(parent.clone(), Role::BuildRoot, Some(PathBuf::new()))
            .unwrap();
        let nested_id = registry
            .add(nested.clone(), Role::Nested, Some(PathBuf::from("world")))
            .unwrap();
        assert_ne!(id, nested_id);
        let event = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path(parent.join("server.jar"))
            .add_path(nested.join("server.jar"))
            .set_user_data(nested_id);
        assert_eq!(
            registry.classify(event),
            (
                hint(true, false, true),
                vec![PathBuf::from("world/server.jar")]
            )
        );
        assert_eq!(
            Role::RootContent.classify(Path::new("plugins"), EventKind::Modify(ModifyKind::Any)),
            Hint::FULL
        );
        assert_eq!(
            Role::LogsRoot.classify(Path::new("logs"), EventKind::Modify(ModifyKind::Any)),
            Hint::FULL
        );
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn fsevents_namespace_and_content_are_distinct() {
        let role = Role::BuildTree;
        let write = EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Content));
        assert_eq!(
            role.classify(Path::new("world/region/r.mca"), write),
            Hint::default()
        );
        assert_eq!(
            role.classify(Path::new("Plugins/a.jar.disabled"), write),
            hint(true, false, true)
        );
        assert_eq!(
            role.classify(
                Path::new(".msstudio/artifacts.json"),
                EventKind::Create(CreateKind::File)
            ),
            Hint::default()
        );
        assert_eq!(
            role.classify(
                Path::new("world/directory"),
                EventKind::Modify(ModifyKind::Name(RenameMode::Any))
            ),
            hint(true, false, false)
        );
        let registry = Registry::default();
        assert_eq!(
            registry
                .classify(
                    Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
                        .set_info("root changed")
                        .add_path(PathBuf::from("/old/root"))
                )
                .0,
            Hint::FULL
        );
    }
    #[cfg(windows)]
    #[test]
    fn recursive_namespace_and_content_are_distinct() {
        let role = Role::BuildTree;
        let write = EventKind::Modify(ModifyKind::Any);
        assert_eq!(
            role.classify(Path::new(r"world\region\r.0.0.mca"), write),
            Hint::default()
        );
        assert_eq!(
            role.classify(
                Path::new(r".msstudio\artifacts.json"),
                EventKind::Create(CreateKind::File)
            ),
            Hint::default()
        );
        assert_eq!(
            role.classify(Path::new(r"Plugins\a.jar.disabled"), write),
            hint(true, false, true)
        );
        assert_eq!(
            role.classify(
                Path::new(r"world\region\r.0.0.mca"),
                EventKind::Create(CreateKind::File)
            ),
            hint(true, false, false)
        );
        assert_eq!(
            role.classify(
                Path::new(r"world\x"),
                EventKind::Modify(ModifyKind::Name(RenameMode::To))
            ),
            hint(true, false, false)
        );
    }
}
