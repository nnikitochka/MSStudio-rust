//! Explorer's recycle API: require a recycle transfer and verify callback identity.
use crate::project_files::safe_open::windows::{FileOptions, PinnedDir};
use crate::projects::EntryKind;
use crate::projects::file_entry::platform::{Revision, Source, revision};
use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use windows::Win32::{
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    },
    UI::Shell::{
        FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE,
        FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
        IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    },
};
use windows::core::{Error, HRESULT, PCWSTR, Ref, Result, implement};
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};

fn abort() -> Error {
    Error::from_hresult(HRESULT(0x80004004u32 as i32))
}
fn shell_path(item: &IShellItem) -> Result<PathBuf> {
    // SAFETY: shell allocates a terminated string using the COM allocator.
    let ptr = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH)? };
    if ptr.is_null() {
        return Err(abort());
    }
    let path = PathBuf::from(OsString::from_wide(unsafe { ptr.as_wide() }));
    unsafe { CoTaskMemFree(Some(ptr.0.cast())) };
    Ok(path)
}
#[derive(Default)]
struct Outcome {
    path: Option<PathBuf>,
    attempted: bool,
    completed: bool,
}
#[implement(IFileOperationProgressSink)]
struct Sink {
    kind: EntryKind,
    expected: Revision,
    original: PathBuf,
    result: Arc<Mutex<Outcome>>,
}
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Err(abort())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Err(abort())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> Result<()> {
        Err(abort())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreDeleteItem(&self, flags: u32, item: Ref<IShellItem>) -> Result<()> {
        // TSF_DELETE_RECYCLE_IF_POSSIBLE must be present. No permanent fallback.
        if flags & 0x80 == 0 {
            return Err(abort());
        }
        let requested = shell_path(item.as_ref().ok_or_else(abort)?)?;
        let requested_parent =
            PinnedDir::open(requested.parent().ok_or_else(abort)?).map_err(|_| abort())?;
        let name = requested.file_name().ok_or_else(abort)?;
        if requested_parent.path().join(name) != self.original {
            return Err(abort());
        }
        let current = requested_parent
            .open_entry(
                name,
                FileOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE),
                self.kind == EntryKind::Directory,
            )
            .map_err(|_| abort())?;
        if revision(&current).ok() != Some(self.expected) {
            return Err(abort());
        }
        let mut outcome = self.result.lock().map_err(|_| abort())?;
        if outcome.attempted {
            return Err(abort());
        }
        outcome.attempted = true;
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        hr: HRESULT,
        new: Ref<IShellItem>,
    ) -> Result<()> {
        let mut outcome = self.result.lock().map_err(|_| abort())?;
        if outcome.completed || !outcome.attempted {
            return Err(abort());
        }
        outcome.path = new.as_ref().and_then(|item| shell_path(item).ok());
        outcome.completed = hr.is_ok() && outcome.path.is_some();
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Err(abort())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
#[derive(Debug)]
pub(super) enum Recycle {
    Verified(PathBuf),
    Refused,
    Uncertain(Option<PathBuf>),
}

pub(super) fn recycle(source: &Source<'_>, kind: EntryKind) -> Recycle {
    // The shell cannot be handed a file handle. Keep the parent chain pinned
    // and deny data writes, but share DELETE for the shell's same-volume move.
    let Ok(guard) = source.parent.open_entry(
        source.name,
        FileOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE),
        kind == EntryKind::Directory,
    ) else {
        return Recycle::Refused;
    };
    if revision(&guard).ok() != Some(source.stamp.file) || !source.unchanged() {
        return Recycle::Refused;
    }
    // SAFETY: initialize COM on this background IO thread for the operation.
    if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
        return Recycle::Refused;
    }
    let _apartment = Apartment;
    let result = Arc::new(Mutex::new(Outcome::default()));
    let sink: IFileOperationProgressSink = Sink {
        kind,
        expected: source.stamp.file,
        original: source.path.clone(),
        result: result.clone(),
    }
    .into();
    // Recycle uses a local disk path understood by the shell (the checked
    // \?\ drive prefix used for NT access is not a shell namespace name).
    let wide: Vec<_> = source.path.as_os_str().encode_wide().collect();
    let wide = wide
        .strip_prefix(&[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16])
        .unwrap_or(&wide);
    let path: Vec<_> = wide.iter().copied().chain(std::iter::once(0)).collect();
    let performed = (|| -> Result<()> {
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)?;
            let operation: IFileOperation =
                CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            // Do not auto-confirm any Shell prompt. FOFX_RECYCLEONDELETE
            // requests recycling rather than permanent deletion; an unsupported
            // destination must be refused, never silently accepted as a nuke.
            operation.SetOperationFlags(
                FOFX_RECYCLEONDELETE
                    | FOFX_EARLYFAILURE
                    | FOF_NOERRORUI
                    | FOF_WANTNUKEWARNING
                    | FOF_SILENT,
            )?;
            operation.DeleteItem(&item, &sink)?;
            operation.PerformOperations()?;
            if operation.GetAnyOperationsAborted()?.as_bool() {
                return Err(abort());
            }
        }
        Ok(())
    })();
    let Ok(mut outcome) = result.lock() else {
        return Recycle::Uncertain(None);
    };
    let recycled = outcome.path.take();
    // PostDeleteItem сообщает конкретный элемент системной корзины.
    // Проверяем физическую идентичность и версию, не только его имя.
    if performed.is_ok()
        && outcome.completed
        && outcome.attempted
        && let Some(path) = recycled.as_ref()
        && let Some(parent) = path.parent().and_then(|p| PinnedDir::open(p).ok())
        && let Some(name) = path.file_name()
        && let Ok(file) = parent.open_entry(
            name,
            FileOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE),
            kind == EntryKind::Directory,
        )
        && let Ok(current) = revision(&file)
        && source.stamp.file.matches_after_move(current)
        && revision(&guard).ok() == Some(current)
    {
        return Recycle::Verified(parent.path().join(name));
    }
    if source.unchanged() && recycled.is_none() {
        Recycle::Refused
    } else {
        Recycle::Uncertain(recycled)
    }
}
