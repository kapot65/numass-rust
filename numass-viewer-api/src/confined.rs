use std::path::{Component, Path, PathBuf};

use server_fn::ServerFnError;

pub(super) struct Resolved {
    pub path: PathBuf,
    #[cfg(target_os = "linux")]
    _handle: std::os::fd::OwnedFd,
}

impl Resolved {
    pub fn error(&self, relative: &Path, error: String) -> ServerFnError {
        // The core includes the input path in non-point and missing-frame errors.
        ServerFnError::new(error.replace(
            self.path.to_string_lossy().as_ref(),
            &relative.to_string_lossy(),
        ))
    }
}

pub(super) async fn point(path: &Path) -> Result<Resolved, ServerFnError> {
    let resolved = resolve(path).await?;
    if !tokio::fs::metadata(&resolved.path)
        .await
        .is_ok_and(|m| m.is_file())
    {
        return Err(ServerFnError::new("expected a regular file"));
    }
    Ok(resolved)
}

pub(super) async fn resolve(path: &Path) -> Result<Resolved, ServerFnError> {
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(ServerFnError::new("invalid viewer path"));
    }
    let root = crate::server::ROOT
        .try_with(Clone::clone)
        .map_err(|_| ServerFnError::new("missing viewer root"))?;
    let relative = path.to_owned();
    tokio::task::spawn_blocking(move || beneath(&root, &relative))
        .await
        .map_err(|_| ServerFnError::new("viewer path lookup failed"))?
        .map_err(|_| ServerFnError::new("viewer path not found or not accessible"))
}

#[cfg(target_os = "linux")]
fn beneath(root: &Path, relative: &Path) -> std::io::Result<Resolved> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, open, openat2};
    use std::os::fd::AsRawFd;

    // The core reopens the path for metadata and data. Pin the same entry across
    // both reads, even if a directory is replaced with a symlink during loading.
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    let directory = open(root, flags | OFlags::DIRECTORY, Mode::empty())?;
    let relative = if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    };
    let handle = openat2(
        directory,
        relative,
        flags,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
    )?;
    Ok(Resolved {
        path: format!("/proc/self/fd/{}", handle.as_raw_fd()).into(),
        _handle: handle,
    })
}

#[cfg(not(target_os = "linux"))]
fn beneath(root: &Path, relative: &Path) -> std::io::Result<Resolved> {
    let root = root.canonicalize()?;
    let path = root.join(relative).canonicalize()?;
    if !path.starts_with(&root) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(Resolved { path })
}
