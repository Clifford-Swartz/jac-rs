//! OS child-process tree guardian.
//!
//! On Windows, assigns spawned child processes to an anonymous Job Object with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Closing the handle (or exiting/crashing
//! the parent process) atomically terminates the entire descendant process tree
//! (e.g. `python.exe -m tools.pp_web` -> `renode.exe` + `ngspice`, or
//! `npx.cmd` -> `node.exe` MCP servers) leaving zero orphaned processes.

use std::sync::OnceLock;

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

    pub struct ProcessJob {
        handle: HANDLE,
    }

    // Win32 Job HANDLEs are thread-safe kernel handles.
    unsafe impl Send for ProcessJob {}
    unsafe impl Sync for ProcessJob {}

    impl ProcessJob {
        pub fn new() -> Option<Self> {
            unsafe {
                let handle = CreateJobObjectW(None, None).ok()?;
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok.is_err() {
                    let _ = CloseHandle(handle);
                    return None;
                }
                Some(Self { handle })
            }
        }

        pub fn assign_pid(&self, pid: u32) -> bool {
            unsafe {
                let Ok(proc_h) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid)
                else {
                    return false;
                };
                let ok = AssignProcessToJobObject(self.handle, proc_h).is_ok();
                let _ = CloseHandle(proc_h);
                ok
            }
        }

        pub fn terminate_all(&self) {
            unsafe {
                let _ = TerminateJobObject(self.handle, 0);
            }
        }
    }

    impl Drop for ProcessJob {
        fn drop(&mut self) {
            unsafe {
                let _ = TerminateJobObject(self.handle, 0);
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::sync::Mutex;

    pub struct ProcessJob {
        pids: Mutex<Vec<u32>>,
    }

    impl ProcessJob {
        pub fn new() -> Option<Self> {
            Some(Self {
                pids: Mutex::new(Vec::new()),
            })
        }

        pub fn assign_pid(&self, pid: u32) -> bool {
            if let Ok(mut g) = self.pids.lock() {
                g.retain(|&p| unsafe { libc::kill(p as i32, 0) == 0 });
                if !g.contains(&pid) {
                    g.push(pid);
                }
            }
            true
        }

        pub fn terminate_all(&self) {
            if let Ok(mut g) = self.pids.lock() {
                for pid in g.drain(..) {
                    unsafe {
                        if libc::kill(pid as i32, 0) == 0 {
                            let _ = libc::kill(pid as i32, libc::SIGTERM);
                        }
                    }
                }
            }
        }
    }

    impl Drop for ProcessJob {
        fn drop(&mut self) {
            self.terminate_all();
        }
    }
}

pub use imp::ProcessJob;

static GLOBAL_JOB: OnceLock<Option<ProcessJob>> = OnceLock::new();

/// Assign a spawned child PID to JAC's global kill-on-close Job Object.
/// Used for MCP servers and app-scoped helpers so they never outlive JAC.
pub fn assign_to_global_job(pid: u32) -> bool {
    let job = GLOBAL_JOB.get_or_init(ProcessJob::new);
    job.as_ref().map(|j| j.assign_pid(pid)).unwrap_or(false)
}

/// Explicitly terminate all processes in JAC's global child Job Object (called on app exit).
pub fn terminate_global_job() {
    if let Some(Some(job)) = GLOBAL_JOB.get() {
        job.terminate_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_and_drops_process_job_cleanly() {
        let job = ProcessJob::new().expect("ProcessJob::new should succeed");
        job.terminate_all();
        drop(job);
    }
}
