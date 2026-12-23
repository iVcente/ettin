//! The few process functions of Windows that the standard library doesn't offer.
//!
//! This is the only module with `unsafe` code.

use crate::model::ProcessIdentity;
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::time::Duration;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER,
    ERROR_NO_MORE_FILES, ERROR_SUCCESS, FILETIME, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::Packaging::Appx::{
    GetPackagePathByFullName, GetPackagesByPackageFamily,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
};
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegDeleteKeyW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, GetProcessTimes, INFINITE, OpenProcess,
    PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, SetEvent, TerminateProcess,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::{HSTRING, PWSTR};

/// The process creation flag that keeps a console program from opening a window.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The process creation flag that takes a program out of the job of whoever starts it.
pub const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// A handle that closes itself.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: Whoever made this value owned the handle, and nothing else closes it.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Opens the running process that `identity` describes. `None` means that it is gone.
fn open(identity: ProcessIdentity, access: PROCESS_ACCESS_RIGHTS) -> io::Result<Option<Handle>> {
    let access = access | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    // SAFETY: OpenProcess() takes plain values and returns an owned handle.
    let handle = match unsafe { OpenProcess(access, false, identity.pid) } {
        Ok(handle) => Handle(handle),
        Err(error) if error.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // SAFETY: The handle is open and allows waiting.
    let ended = unsafe { WaitForSingleObject(handle.0, 0) } == WAIT_OBJECT_0;
    if ended || creation_time(handle.0)? != identity.created {
        return Ok(None);
    }
    Ok(Some(handle))
}

/// Returns when the process behind `handle` was created.
fn creation_time(handle: HANDLE) -> io::Result<u64> {
    let mut created = FILETIME::default();
    let mut unused = [FILETIME::default(); 3];
    let [exit, kernel, user] = &mut unused;
    // SAFETY: The handle allows queries and all four pointers are valid for the call.
    unsafe { GetProcessTimes(handle, &mut created, exit, kernel, user) }?;
    Ok(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

/// Returns the identity of this process.
///
/// # Errors
///
/// Returns an error if Windows doesn't tell its creation time.
pub fn current() -> io::Result<ProcessIdentity> {
    // SAFETY: GetCurrentProcess() returns a constant that needs no closing.
    let created = creation_time(unsafe { GetCurrentProcess() })?;
    Ok(ProcessIdentity {
        pid: std::process::id(),
        created,
    })
}

/// Returns true if the process is still running, or if that can't be determined.
///
/// Doubt counts as running, because the opposite could start a second writer.
pub fn is_alive(identity: ProcessIdentity) -> bool {
    match open(identity, PROCESS_ACCESS_RIGHTS(0)) {
        Ok(process) => process.is_some(),
        Err(error) => {
            tracing::warn!(pid = identity.pid, %error, "Could not check a process, treating it as running.");
            true
        }
    }
}

/// A sign for other programs, which lasts until this value or the process is gone.
pub struct Sign(#[expect(dead_code, reason = "the handle only has to stay open")] Handle);

/// Puts up a sign called `name`. The installer looks for that of the dashboard.
///
/// # Errors
///
/// Returns an error if Windows doesn't allow it.
pub fn put_up_sign(name: &str) -> io::Result<Sign> {
    // SAFETY: The name outlives the call, which returns an owned handle.
    let mutex = unsafe { CreateMutexW(None, false, &HSTRING::from(name)) }?;
    Ok(Sign(Handle(mutex)))
}

/// Returns the folder of the installed store app of this package `family`, if there is one.
pub fn package_folder(family: &str) -> Option<PathBuf> {
    let family = HSTRING::from(family);
    let (mut count, mut length) = (0, 0);
    // SAFETY: Without buffers the call only writes the two sizes.
    let result =
        unsafe { GetPackagesByPackageFamily(&family, &mut count, None, &mut length, None) };
    if result != ERROR_INSUFFICIENT_BUFFER || count == 0 {
        return None;
    }
    let mut names = vec![PWSTR::null(); count as usize];
    let mut text = vec![0_u16; length as usize];
    // SAFETY: Both buffers have the sizes that Windows asked for, and get checked against them.
    let result = unsafe {
        GetPackagesByPackageFamily(
            &family,
            &mut count,
            Some(names.as_mut_ptr()),
            &mut length,
            Some(PWSTR(text.as_mut_ptr())),
        )
    };
    if result != ERROR_SUCCESS || count == 0 {
        return None;
    }
    let mut path = vec![0_u16; 32_768];
    let mut length = u32::try_from(path.len()).expect("the buffer is small");
    // SAFETY: The name points into `text`, which is still alive, and the length is that of `path`.
    let result =
        unsafe { GetPackagePathByFullName(names[0], &mut length, Some(PWSTR(path.as_mut_ptr()))) };
    // The length includes the zero at the end.
    let end = usize::try_from(length).ok()?.checked_sub(1)?;
    (result == ERROR_SUCCESS).then(|| OsString::from_wide(&path[..end]).into())
}

/// Returns the program file that the process with ID `pid` is running.
///
/// # Errors
///
/// Returns an error if the process is gone or Windows doesn't tell.
pub fn program_of(pid: u32) -> io::Result<PathBuf> {
    // SAFETY: OpenProcess() takes plain values and returns an owned handle.
    let process = Handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }?);
    let mut buffer = vec![0_u16; 32_768];
    let mut length = u32::try_from(buffer.len()).expect("the buffer is small");
    let text = PWSTR(buffer.as_mut_ptr());
    // SAFETY: The handle allows queries, and `length` holds the size of the buffer behind `text`.
    unsafe { QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, text, &mut length) }?;
    let length = usize::try_from(length).expect("the length fits the buffer");
    Ok(PathBuf::from(OsString::from_wide(&buffer[..length])))
}

/// Returns the file name and ID of a running program whose file name is in `names`, if there is one.
///
/// Upper and lower case don't matter.
///
/// # Errors
///
/// Returns an error if Windows doesn't list the programs.
pub fn find_program(names: &[String]) -> io::Result<Option<(String, u32)>> {
    // SAFETY: The call takes plain values and returns an owned handle.
    let snapshot = Handle(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }?);
    let mut entry = PROCESSENTRY32W {
        dwSize: u32::try_from(size_of::<PROCESSENTRY32W>()).expect("the structure is small"),
        ..Default::default()
    };
    // SAFETY: The snapshot is open, and `entry` is valid and knows its own size.
    let mut next = unsafe { Process32FirstW(snapshot.0, &mut entry) };
    loop {
        match next {
            Ok(()) => {}
            Err(error) if error.code() == ERROR_NO_MORE_FILES.to_hresult() => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let length = entry.szExeFile.iter().position(|unit| *unit == 0);
        let name = &entry.szExeFile[..length.unwrap_or(entry.szExeFile.len())];
        let name = String::from_utf16_lossy(name);
        if names
            .iter()
            .any(|wanted| wanted.eq_ignore_ascii_case(&name))
        {
            return Ok(Some((name, entry.th32ProcessID)));
        }
        // SAFETY: Like above.
        next = unsafe { Process32NextW(snapshot.0, &mut entry) };
    }
}

/// Ends the process if it is still the same one.
///
/// # Errors
///
/// Returns an error if Windows refuses.
pub fn terminate(identity: ProcessIdentity) -> io::Result<()> {
    if let Some(process) = open(identity, PROCESS_TERMINATE)? {
        // SAFETY: The handle allows termination, and its identity was checked while it was open.
        unsafe { TerminateProcess(process.0, 1) }?;
    }
    Ok(())
}

/// Ties every process that this one starts to its own lifetime.
///
/// When this process ends for any reason, Windows ends the others too. No orphan can keep writing.
///
/// With `services_may_leave`, a program started with [`CREATE_BREAKAWAY_FROM_JOB`] lives on. Unreal
/// starts the cache server that way that all its editors share.
///
/// # Errors
///
/// Returns an error if Windows refuses the job.
pub fn contain_children(services_may_leave: bool) -> io::Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if services_may_leave {
        limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    }
    let size = u32::try_from(size_of_val(&limits)).expect("the structure is small");
    // SAFETY: The pointer and the size describe `limits`, which outlives the call. The job handle is
    // left open on purpose. Windows closes it when this process ends, which ends the job.
    unsafe {
        let job = CreateJobObjectW(None, None)?;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size,
        )?;
        AssignProcessToJobObject(job, GetCurrentProcess())?;
    }
    Ok(())
}

/// Returns the processor time that all processes in the job of this one have used so far.
///
/// # Errors
///
/// Returns an error if Windows doesn't tell, or this process isn't in a job.
pub fn job_time() -> io::Result<Duration> {
    let mut usage = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    let size = u32::try_from(size_of_val(&usage)).expect("the structure is small");
    // SAFETY: The pointer and the size describe `usage`, which outlives the call. Without a job handle
    // the call uses the job of this process.
    unsafe {
        QueryInformationJobObject(
            None,
            JobObjectBasicAccountingInformation,
            (&raw mut usage).cast(),
            size,
            None,
        )?;
    }
    let ticks = usage.TotalUserTime + usage.TotalKernelTime;
    Ok(Duration::from_nanos(
        u64::try_from(ticks).unwrap_or(0) * 100,
    ))
}

/// Asks Windows to keep the computer awake, or takes that back. The screen may still turn off.
///
/// It lasts until the calling thread takes it back or ends.
pub fn keep_awake(wanted: bool) {
    let state = if wanted {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: The call only takes flags.
    if unsafe { SetThreadExecutionState(state) }.0 == 0 {
        tracing::warn!(wanted, "Could not change whether the computer stays awake.");
    }
}

/// Returns the text `name` of the registry `key` of this user, if there is one.
pub fn read_registry(key: &str, name: &str) -> Option<String> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut text = vec![0_u16; 32_768];
    let mut bytes = u32::try_from(size_of_val(text.as_slice())).expect("the buffer is small");
    // SAFETY: Both names outlive the call, and `bytes` holds the size of the buffer.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    let end = text.iter().position(|unit| *unit == 0)?;
    (result == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&text[..end]))
}

/// Writes `text` as `name` into the registry `key` of this user and creates the key if necessary.
///
/// # Errors
///
/// Returns an error if Windows refuses.
pub fn write_registry(key: &str, name: &str, text: &str) -> io::Result<()> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let bytes = u32::try_from(size_of_val(units.as_slice())).map_err(io::Error::other)?;
    // SAFETY: The pointer and the size describe `units`, which outlives the call.
    let result = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            REG_SZ.0,
            Some(units.as_ptr().cast()),
            bytes,
        )
    };
    Ok(result.ok()?)
}

/// Removes the value `name` from the registry `key` of this user.
///
/// # Errors
///
/// Returns an error if Windows refuses or there is no such value.
pub fn delete_registry(key: &str, name: &str) -> io::Result<()> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    // SAFETY: Both names outlive the call.
    Ok(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &key, &name) }.ok()?)
}

/// Removes the registry `key` of this user, which must not have keys inside.
///
/// # Errors
///
/// Returns an error if Windows refuses or there is no such key.
pub fn delete_registry_key(key: &str) -> io::Result<()> {
    // SAFETY: The name outlives the call.
    Ok(unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(key)) }.ok()?)
}

/// A bell that one process rings and another one with the same name for it hears.
pub struct Bell(Handle);

// SAFETY: Windows allows every thread to use the handle of an event.
unsafe impl Send for Bell {}

impl Bell {
    /// Returns the bell called `name`, and whether another process has it already.
    ///
    /// # Errors
    ///
    /// Returns an error if Windows doesn't allow it.
    pub fn new(name: &str) -> io::Result<(Self, bool)> {
        // SAFETY: The name outlives the call, which returns an owned handle.
        let event = unsafe { CreateEventW(None, false, false, &HSTRING::from(name)) }?;
        // SAFETY: Nothing was called in between, so this is the result of the call above.
        let known = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        Ok((Self(Handle(event)), known))
    }

    /// Rings it, and allows whoever hears it to come to the front.
    ///
    /// # Errors
    ///
    /// Returns an error if Windows refuses.
    pub fn ring(&self) -> io::Result<()> {
        // SAFETY: The call only takes a number. Without it the window would only blink.
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        // SAFETY: The handle is open.
        Ok(unsafe { SetEvent(self.0.0) }?)
    }

    /// Waits until another process rings it. Returns false if that can't happen any more.
    pub fn wait(&self) -> bool {
        // SAFETY: The handle is open and allows waiting.
        unsafe { WaitForSingleObject(self.0.0, INFINITE) == WAIT_OBJECT_0 }
    }
}
