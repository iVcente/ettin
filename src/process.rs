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
    CloseHandle, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows::core::PWSTR;

/// The process creation flag that keeps a console program from opening a window.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The process creation flag that takes a program out of the job of whoever starts it.
pub const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// A process handle that closes itself.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: The handle came from OpenProcess() and nothing else closes it.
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
/// # Errors
///
/// Returns an error if Windows refuses the job.
pub fn contain_children() -> io::Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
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
