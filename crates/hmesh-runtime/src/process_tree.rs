//! Only operates on a process started by this runtime. Never enumerates or kills
//! unrelated harness processes; process isolation is not a filesystem sandbox.
#[cfg(windows)]
use anyhow::{Context, Result, bail};
#[cfg(windows)]
use tokio::process::{Child, Command};

/// Keep a detached daemon from retaining the caller's redirected streams.
/// Windows can pass extra inheritable handles to a child even when its
/// standard streams are explicitly redirected. A client waiting for EOF
/// would then block until the daemon stopped.
#[cfg(windows)]
pub fn exclude_stdio_pipes_from_children() -> Result<()> {
    use std::{io, os::windows::io::AsRawHandle};
    use windows_sys::Win32::{
        Foundation::{HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation},
        Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
    };
    for pipe in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        if pipe.is_null() || pipe == INVALID_HANDLE_VALUE {
            continue;
        }
        // SAFETY: these are borrowed process standard handles. We only clear
        // the inheritance flag on pipes, without closing or redirecting them.
        unsafe {
            if GetFileType(pipe) == FILE_TYPE_PIPE
                && SetHandleInformation(pipe, HANDLE_FLAG_INHERIT, 0) == 0
            {
                return Err(io::Error::last_os_error()).context("isolate daemon from caller pipes");
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, HANDLE},
        System::{
            JobObjects::*,
            Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };
    pub struct ProcessTree {
        job: HANDLE,
    }
    // SAFETY: the owned kernel handle has no thread affinity and is closed once.
    unsafe impl Send for ProcessTree {}
    pub fn workspace_process_active(pid: u32) -> Result<bool> {
        // Read-only query. A missing PID is distinct from an inaccessible live process.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            let error = std::io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                Ok(false)
            } else {
                Err(error.into())
            };
        }
        let mut exit_code = 0;
        let result = unsafe { GetExitCodeProcess(process, &mut exit_code) };
        let error = std::io::Error::last_os_error();
        unsafe {
            CloseHandle(process);
        }
        const STILL_ACTIVE_EXIT_CODE: u32 = 259;
        if result != 0 {
            Ok(exit_code == STILL_ACTIVE_EXIT_CODE)
        } else {
            Err(error.into())
        }
    }
    impl ProcessTree {
        pub fn configure(_command: &mut Command) {}
        pub fn refresh(&self) -> Result<()> {
            Ok(())
        }
        pub fn attach(child: &Child) -> Result<Self> {
            // SAFETY: all pointers are valid for the duration of each call.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    bail!("cannot create per-run Windows Job Object");
                }
                let tree = Self { job };
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &limits as *const _ as *const _,
                    std::mem::size_of_val(&limits) as u32,
                ) == 0
                {
                    bail!("cannot configure per-run Job Object");
                }
                let process = child.raw_handle().context("child process has no handle")?;
                if AssignProcessToJobObject(job, process as HANDLE) == 0 {
                    bail!("cannot attach harness to tracked Job Object");
                }
                Ok(tree)
            }
        }
        pub fn terminate(&self) -> Result<()> {
            // SAFETY: this handle belongs only to this managed run's Job Object.
            if unsafe { TerminateJobObject(self.job, 1) } == 0 {
                bail!("cannot terminate managed process tree");
            }
            Ok(())
        }
        pub fn stopped(&self) -> Result<bool> {
            let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION =
                unsafe { std::mem::zeroed() };
            // SAFETY: the output buffer matches the requested information class.
            if unsafe {
                QueryInformationJobObject(
                    self.job,
                    JobObjectBasicAccountingInformation,
                    &mut accounting as *mut _ as *mut _,
                    std::mem::size_of_val(&accounting) as u32,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                bail!("cannot inspect managed process tree");
            }
            Ok(accounting.ActiveProcesses == 0)
        }
    }
    impl Drop for ProcessTree {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.job);
            }
        }
    }
}

#[cfg(unix)]
#[path = "process_tree_unix.rs"]
mod platform;
pub use platform::{ProcessTree, workspace_process_active};
