use super::{Answer, Caret, Command, DEFS, Path, Query, Result, Session, check_size};
use std::{path::PathBuf, time::Duration};
use tokio::{sync::Semaphore, time::timeout};

const ROOT: &str = "/work";
static SLOTS: Semaphore = Semaphore::const_new(2);

/// One private language server per request. Never fall back to a native session.
pub async fn web(
    query: Query,
    text: String,
    at: Caret,
) -> std::result::Result<Answer, &'static str> {
    check_size(&text)?;
    let Ok(_permit) = SLOTS.try_acquire() else {
        // Keep saturation distinguishable from transport and sandbox failures.
        return Ok(Answer::Busy);
    };
    timeout(Duration::from_secs(5), async {
        let mut session = start()
            .await
            .map_err(|_| "Sandboxed Luau LSP unavailable")?;
        let answer = session.query(0, query, &text, at).await;
        let _ = session.shutdown().await;
        answer
    })
    .await
    .map_err(|_| "Luau LSP timed out")?
}

#[cfg(test)]
#[tokio::test]
async fn web_busy_is_a_retryable_answer_not_an_rpc_error() {
    let _slots = SLOTS.try_acquire_many(2).unwrap();
    let result = web(
        Query::Diagnostics,
        String::new(),
        Caret { line: 0, column: 0 },
    )
    .await;
    assert!(matches!(result, Ok(Answer::Busy)));
}

async fn start() -> Result<Session> {
    if !cfg!(target_os = "linux") {
        return Err("Linux bubblewrap required".into());
    }
    let binary = PathBuf::from(std::env::var_os("NUMASS_WEB_LUAU_LSP").ok_or("Missing luau-lsp")?);
    if !binary.is_absolute() || !binary.is_file() {
        return Err("Expected an absolute luau-lsp executable path".into());
    }
    let workspace = Session::workspace(DEFS)?;
    let mut command = Command::new("/usr/bin/prlimit");
    command.args([
        "--as=1073741824",
        "--cpu=4",
        "--nofile=64",
        "--core=0",
        "--fsize=0",
        "--",
        "/usr/bin/bwrap",
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--cap-drop",
        "ALL",
        "--hostname",
        "luau",
    ]);
    // Support static binaries and common glibc layouts without exposing /usr, /etc or /proc.
    for loader in ["/lib64/ld-linux-x86-64.so.2", "/lib/ld-linux-aarch64.so.1"] {
        command.args(["--ro-bind-try", loader, loader]);
    }
    for dir in [
        "/lib/x86_64-linux-gnu",
        "/lib/aarch64-linux-gnu",
        "/lib64",
        "/lib",
    ] {
        for lib in [
            "libc.so.6",
            "libm.so.6",
            "libstdc++.so.6",
            "libgcc_s.so.1",
            "libpthread.so.0",
            "libdl.so.2",
            "librt.so.1",
        ] {
            let path = format!("{dir}/{lib}");
            command.args(["--ro-bind-try", &path, &path]);
        }
    }
    command
        .arg("--ro-bind")
        .arg(binary)
        .arg("/luau-lsp")
        .arg("--ro-bind")
        .arg(workspace.path())
        .arg(ROOT)
        .args(["--remount-ro", "/", "--chdir", ROOT, "--", "/luau-lsp"]);
    Session::launch(command, workspace, Path::new(ROOT)).await
}
