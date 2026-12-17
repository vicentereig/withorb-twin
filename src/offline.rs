//! Apply before registering handlers, after binding the only public listener.
//! Failure to install a policy is a startup error. There is no opt-out flag.

#[cfg(target_os = "macos")]
pub fn restrict() -> anyhow::Result<()> {
    use std::ffi::{CStr, c_char, c_int};

    unsafe extern "C" {
        fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
        fn sandbox_free_error(error: *mut c_char);
    }

    // Block new outbound connections, including the system DNS service.
    let profile = c"(version 1)
        (allow default)
        (deny network-outbound)
        (deny mach-lookup (global-name \"com.apple.mDNSResponder\"))";
    let mut error = std::ptr::null_mut();
    // SAFETY: the profile is NUL terminated. The OS owns any diagnostic
    // until we release it with sandbox_free_error after copying the string.
    unsafe {
        if sandbox_init(profile.as_ptr(), 0, &mut error) != 0 {
            let message = if error.is_null() {
                std::io::Error::last_os_error().to_string()
            } else {
                let message = CStr::from_ptr(error).to_string_lossy().into_owned();
                sandbox_free_error(error);
                message
            };
            anyhow::bail!("Cannot install offline sandbox: {message}");
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn restrict() -> anyhow::Result<()> {
    use seccompiler::{BpfProgram, SeccompAction, SeccompFilter};
    // accept() and read/write on established connections remain available.
    let blocked = [
        libc::SYS_socket,
        libc::SYS_connect,
        libc::SYS_io_uring_setup,
    ];
    let filter: BpfProgram = SeccompFilter::new(
        blocked.into_iter().map(|nr| (nr, vec![])).collect(),
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EPERM as u32),
        std::env::consts::ARCH.try_into()?,
    )?
    .try_into()?;
    seccompiler::apply_filter_all_threads(&filter)?;
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn restrict() -> anyhow::Result<()> {
    anyhow::bail!("Offline sandbox unavailable on this platform")
}
