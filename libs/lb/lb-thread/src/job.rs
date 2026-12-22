use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};

pub(crate) struct Job(OwnedHandle);

impl Job {
    pub(crate) fn holding(process: RawHandle) -> Option<Self> {
        let made = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if made.is_null() {
            return None;
        }
        let job = Job(unsafe { OwnedHandle::from_raw_handle(made) });
        let held = job.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
            && unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), process) } != 0;
        held.then_some(job)
    }

    fn limit(&self, flags: u32) -> bool {
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = flags;
        let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        let set = unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size,
            )
        };
        set != 0
    }

    pub(crate) fn end(&self) {
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
    }

    pub(crate) fn release(self) {
        self.limit(0);
    }
}
