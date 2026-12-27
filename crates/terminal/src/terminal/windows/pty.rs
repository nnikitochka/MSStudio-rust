//! Native ConPTY: explicit application, no shell expansion or inherited handles.
use super::super::{Failure, Size, metrics::RawMetrics};
use libloading::Library;
use std::{
    ffi::{OsStr, OsString, c_void},
    fs::File,
    io,
    mem::{size_of, zeroed},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
        Globalization::{CSTR_GREATER_THAN, CSTR_LESS_THAN, CompareStringOrdinal},
        System::{
            Console::{COORD, HPCON},
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject, TerminateJobObject,
            },
            Pipes::CreatePipe,
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{
                CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
                DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
                GetProcessTimes, INFINITE, InitializeProcThreadAttributeList,
                LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW,
                STARTUPINFOW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
            },
        },
    },
    core::HRESULT,
};

pub(super) fn raw(handle: &OwnedHandle) -> HANDLE {
    handle.as_raw_handle()
}
pub(super) fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: this constructor takes sole ownership of a successful Win32 handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}
fn ok(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (null_mut(), null_mut());
    // Null SECURITY_ATTRIBUTES creates non-inheritable handles.
    ok(unsafe { CreatePipe(&mut read, &mut write, null(), 16 * 1024) })?;
    Ok((owned(read)?, owned(write)?))
}
fn coord(size: Size) -> COORD {
    COORD {
        X: size.columns as i16,
        Y: size.rows as i16,
    }
}
type Create = unsafe extern "system" fn(COORD, HANDLE, HANDLE, u32, *mut HPCON) -> HRESULT;
type Resize = unsafe extern "system" fn(HPCON, COORD) -> HRESULT;
type Close = unsafe extern "system" fn(HPCON);

struct Api {
    create: Create,
    resize: Resize,
    close: Close,
    _kernel: Library,
}
impl Api {
    fn load() -> Option<Self> {
        // kernel32 is already loaded by the process. Do not search PATH or cwd
        // for conpty.dll, and don't prevent the GUI from starting on old Windows.
        let kernel = Library::from(
            libloading::os::windows::Library::open_already_loaded("kernel32.dll").ok()?,
        );
        // SAFETY: the types match the generated Win32 ConPTY signatures.
        // Keep the module reference until after Console::drop calls close.
        unsafe {
            Some(Self {
                create: *kernel.get::<Create>(b"CreatePseudoConsole\0").ok()?,
                resize: *kernel.get::<Resize>(b"ResizePseudoConsole\0").ok()?,
                close: *kernel.get::<Close>(b"ClosePseudoConsole\0").ok()?,
                _kernel: kernel,
            })
        }
    }
}
pub(super) struct Console {
    handle: HPCON,
    api: Api,
}
impl Console {
    pub(super) fn open(size: Size) -> Result<(Self, File, File), Failure> {
        let api = Api::load().ok_or(Failure::Platform)?;
        let (input_child, input) = pipe().map_err(|_| Failure::Pty)?;
        let (output, output_child) = pipe().map_err(|_| Failure::Pty)?;
        let mut handle = 0;
        // SAFETY: synchronous, non-inheritable pipe handles remain live until
        // CreatePseudoConsole returns; ConPTY duplicates them on success.
        let hr = unsafe {
            (api.create)(
                coord(size),
                raw(&input_child),
                raw(&output_child),
                0,
                &mut handle,
            )
        };
        if hr < 0 || handle == 0 {
            return Err(Failure::Pty);
        }
        Ok((Self { handle, api }, File::from(output), File::from(input)))
    }
    pub(super) fn resize(&self, size: Size) -> bool {
        unsafe { (self.api.resize)(self.handle, coord(size)) >= 0 }
    }
    pub(super) fn spawn(
        &self,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
    ) -> io::Result<Process> {
        let mut attributes = Attributes::new()?;
        ok(unsafe {
            UpdateProcThreadAttribute(
                attributes.ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                self.handle as *const c_void,
                size_of::<HPCON>(),
                null_mut(),
                null(),
            )
        })?;
        let mut startup: STARTUPINFOEXW = unsafe { zeroed() };
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        // Clear inherited standard handles even when the parent is launched
        // with redirected stdout/stderr. ConPTY provides the console handles.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.lpAttributeList = attributes.ptr();
        let mut proc: PROCESS_INFORMATION = unsafe { zeroed() };
        let application = utf16_z(program.as_os_str())?;
        let directory = utf16_z(cwd.as_os_str())?;
        let mut command = command_line(program.as_os_str(), args)?;
        let environment = environment()?;
        let job = job()?;
        // No ambiguous executable search: both the application name and argv[0]
        // are explicit. Child starts suspended so it cannot escape the job.
        ok(unsafe {
            CreateProcessW(
                application.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr().cast(),
                directory.as_ptr(),
                &startup.StartupInfo as *const STARTUPINFOW,
                &mut proc,
            )
        })?;
        let process = owned(proc.hProcess)?;
        let thread = owned(proc.hThread)?;
        if unsafe { AssignProcessToJobObject(raw(&job), raw(&process)) } == 0 {
            let error = io::Error::last_os_error();
            // Process is still suspended and is exactly this owned child.
            unsafe {
                TerminateProcess(raw(&process), 1);
                WaitForSingleObject(raw(&process), INFINITE);
            }
            return Err(error);
        }
        let process = Process {
            id: proc.dwProcessId,
            handle: process,
            job,
        };
        if unsafe { ResumeThread(raw(&thread)) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        Ok(process)
    }
}
impl Drop for Console {
    fn drop(&mut self) {
        // Caller keeps the output drain alive until this returns. On Windows
        // 10 ClosePseudoConsole may synchronously flush the final output.
        unsafe { (self.api.close)(self.handle) };
    }
}

struct Attributes(Vec<usize>);
impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0usize;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        }
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        // Win32 attribute structures require pointer alignment.
        let mut memory = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        ok(unsafe {
            InitializeProcThreadAttributeList(memory.as_mut_ptr().cast(), 1, 0, &mut bytes)
        })?;
        Ok(Self(memory))
    }
    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}
fn job() -> io::Result<OwnedHandle> {
    let handle = owned(unsafe { CreateJobObjectW(null(), null()) })?;
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    ok(unsafe {
        SetInformationJobObject(
            raw(&handle),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    })?;
    Ok(handle)
}
pub(super) struct Process {
    id: u32,
    handle: OwnedHandle,
    job: OwnedHandle,
}
impl Process {
    pub(super) fn id(&self) -> u32 {
        self.id
    }
    pub(super) fn handle(&self) -> HANDLE {
        raw(&self.handle)
    }
    pub(super) fn read_metrics(&self) -> RawMetrics {
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let ticks = |value: FILETIME| {
            (u128::from(value.dwHighDateTime) << 32) | u128::from(value.dwLowDateTime)
        };
        // SAFETY: дескриптор принадлежит ровно нашему дочернему процессу,
        // все четыре выходных указателя указывают на локальные FILETIME.
        let cpu_nanos = if unsafe {
            GetProcessTimes(
                self.handle(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        } != 0
        {
            (ticks(kernel) + ticks(user)).checked_mul(100)
        } else {
            None
        };
        let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: size,
            ..Default::default()
        };
        // SAFETY: тот же живой дескриптор и структура точного размера.
        let resident_bytes =
            (unsafe { K32GetProcessMemoryInfo(self.handle(), &mut counters, size) } != 0)
                .then_some(counters.WorkingSetSize as u64);
        RawMetrics {
            cpu_nanos,
            resident_bytes,
            heap_max_bytes: None,
        }
    }
    pub(super) fn exit_code(&self) -> Option<i32> {
        if unsafe { WaitForSingleObject(self.handle(), 0) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0;
        (unsafe { GetExitCodeProcess(self.handle(), &mut code) } != 0).then_some(code as i32)
    }
    pub(super) fn shutdown(&self) {
        // Only our job and the owned process handle; never a reused numeric PID.
        unsafe {
            let terminated = TerminateJobObject(raw(&self.job), 1) != 0
                || (WaitForSingleObject(self.handle(), 0) != WAIT_OBJECT_0
                    && TerminateProcess(self.handle(), 1) != 0);
            if terminated {
                WaitForSingleObject(self.handle(), INFINITE);
            }
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn utf16(value: &OsStr) -> io::Result<Vec<u16>> {
    let value: Vec<u16> = value.encode_wide().collect();
    if value.contains(&0) {
        Err(io::ErrorKind::InvalidInput.into())
    } else {
        Ok(value)
    }
}
fn utf16_z(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut value = utf16(value)?;
    value.push(0);
    Ok(value)
}
fn command_line(program: &OsStr, args: &[OsString]) -> io::Result<Vec<u16>> {
    // Quote argv[0] and arguments only when needed. A literal quoted
    // /d switch is not accepted by cmd.exe. Java uses the CRT convention;
    // preserve UTF-16 paths and escape quotes/backslashes exactly.
    let mut result = Vec::new();
    for arg in std::iter::once(program).chain(args.iter().map(OsString::as_os_str)) {
        let arg = utf16(arg)?;
        let first = result.is_empty();
        if !first {
            result.push(b' ' as u16);
        }
        let quote =
            first || arg.is_empty() || arg.iter().any(|&c| c == b' ' as u16 || c == b'\t' as u16);
        if quote {
            result.push(b'"' as u16);
        }
        let mut slashes = 0;
        for c in arg {
            if c == b'\\' as u16 {
                slashes += 1;
                continue;
            }
            result.extend(std::iter::repeat_n(
                b'\\' as u16,
                if c == b'"' as u16 {
                    slashes * 2 + 1
                } else {
                    slashes
                },
            ));
            slashes = 0;
            result.push(c);
        }
        result.extend(std::iter::repeat_n(
            b'\\' as u16,
            if quote { slashes * 2 } else { slashes },
        ));
        if quote {
            result.push(b'"' as u16);
        }
        if result.len() >= 32767 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    result.push(0);
    Ok(result)
}
fn compare(a: &[u16], b: &[u16]) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    // SAFETY: slice lengths correspond to the valid UTF-16 buffers.
    match unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) }
    {
        CSTR_LESS_THAN => Less,
        CSTR_GREATER_THAN => Greater,
        _ => Equal,
    }
}
pub(super) fn same_name(a: &OsStr, b: &OsStr) -> bool {
    compare(
        &a.encode_wide().collect::<Vec<_>>(),
        &b.encode_wide().collect::<Vec<_>>(),
    )
    .is_eq()
}
fn environment() -> io::Result<Vec<u16>> {
    let mut vars = Vec::new();
    for (name, value) in std::env::vars_os() {
        if same_name(&name, OsStr::new("TERM")) || same_name(&name, OsStr::new("COLORTERM")) {
            continue;
        }
        vars.push((utf16(&name)?, utf16(&value)?));
    }
    for (name, value) in [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")] {
        vars.push((
            name.encode_utf16().collect(),
            value.encode_utf16().collect(),
        ));
    }
    vars.sort_by(|(a, _), (b, _)| compare(a, b));
    vars.dedup_by(|(a, _), (b, _)| compare(a, b).is_eq());
    let mut block = Vec::new();
    for (name, value) in vars {
        block.extend(name);
        block.push(b'=' as u16);
        block.extend(value);
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_argv_preserves_spaces_quotes_trailing_slash_and_unicode() {
        let program = OsStr::new(r"C:\Program Files\Java\java.exe");
        let args = ["", "hello world", "a\"b", r"C:\one two\", "テスト"].map(OsString::from);
        let line = command_line(program, &args).unwrap();
        assert_eq!(
            String::from_utf16(&line[..line.len() - 1]).unwrap(),
            r#""C:\Program Files\Java\java.exe" "" "hello world" a\"b "C:\one two\\" テスト"#
        );
        assert_eq!(line.last(), Some(&0));
    }
}
