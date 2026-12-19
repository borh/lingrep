//! The process's open-file limit (`RLIMIT_NOFILE`).

#[cfg(unix)]
use nix::sys::resource::{Resource, getrlimit, setrlimit};

/// Attempts to raise the soft open-file limit to the hard limit, capped at
/// `kern.maxfilesperproc` on macOS; unsupported platforms and system-call errors are ignored.
pub fn raise_soft_limit() {
    #[cfg(unix)]
    {
        let Ok((soft, hard)) = getrlimit(Resource::RLIMIT_NOFILE) else {
            return;
        };
        #[cfg(target_os = "macos")]
        let target = max_files_per_process().map_or(hard, |cap| hard.min(cap));
        #[cfg(not(target_os = "macos"))]
        let target = hard;
        if target > soft {
            let _ = setrlimit(Resource::RLIMIT_NOFILE, target, hard);
        }
    }
}

#[cfg(target_os = "macos")]
fn max_files_per_process() -> Option<libc::rlim_t> {
    use sysctl::{Ctl, CtlValue, Sysctl as _};

    match Ctl::new("kern.maxfilesperproc").ok()?.value().ok()? {
        CtlValue::Int(value) if value > 0 => Some(libc::rlim_t::from(value.unsigned_abs())),
        _ => None,
    }
}

/// The soft open-file limit and the descriptors this process has open.
#[derive(Clone, Copy, Debug)]
pub struct OpenFiles {
    pub limit: usize,
    pub open: usize,
}

impl OpenFiles {
    /// Returns `None` if the open-file limit or `/dev/fd` cannot be read.
    pub fn current() -> Option<Self> {
        #[cfg(unix)]
        {
            let (soft, _) = getrlimit(Resource::RLIMIT_NOFILE).ok()?;
            let limit = usize::try_from(soft).ok()?;
            let open = std::fs::read_dir("/dev/fd").ok()?.count();
            Some(Self { limit, open })
        }
        #[cfg(not(unix))]
        None
    }

    /// Returns the remaining file descriptors available under the soft limit.
    pub fn available(self) -> usize {
        self.limit.saturating_sub(self.open)
    }
}
