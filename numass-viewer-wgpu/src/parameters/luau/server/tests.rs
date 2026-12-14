use super::*;
use std::path::PathBuf;

#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0"]
async fn live_hover() -> Result<()> {
    let mut session = Session::start(&binary(), DEFS).await?;
    let text = "-- header\r\nreturn 'я😀', static_params.hv";
    let at = Caret {
        line: 1,
        column: "return 'я😀', static_params.h".len(),
    };
    let value = session.hover(1, text, at).await?;
    assert!(value.contains("number"), "{value}");
    session.shutdown().await
}

#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0"]
async fn live_diagnostics_clear_after_fix() -> Result<()> {
    let mut session = Session::start(&binary(), DEFS).await?;
    let invalid = "return function(c: Channel)\r\n host.fir(c, 'я😀', 2, 3)\r\nend";
    let errors = session.diagnostics(4, invalid).await?;
    assert!(errors.iter().any(|(at, _)| at.line == 1), "{errors:?}");
    let fixed = invalid.replace("'я😀'", "1");
    assert!(session.diagnostics(4, &fixed).await?.is_empty());
    session.shutdown().await
}

#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0"]
async fn live_broken_definitions() -> Result<()> {
    let mut session = Session::start(&binary(), "declare host: {").await?;
    let result = session.diagnostics(1, "return host").await;
    assert!(result.unwrap_err().to_string().contains("defs.d.luau"));
    session.shutdown().await
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0 and procfs"]
async fn live_private_child() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let session = Session::start(&binary(), DEFS).await?;
    let pid = session.process.id().unwrap();
    let path = session.workspace.path().to_owned();
    assert!(std::fs::read(format!("/proc/{pid}/environ"))?.is_empty());
    assert_eq!(path.metadata()?.permissions().mode() & 0o077, 0);
    session.shutdown().await?;
    assert!(!path.exists());
    assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
    Ok(())
}

#[tokio::test]
async fn missing_binary_is_recoverable() {
    let empty = tempfile::tempdir().unwrap();
    assert!(
        Session::start(&empty.path().join("absent"), DEFS)
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0"]
async fn live_crash_fails_pending_work() -> Result<()> {
    let mut session = Session::start(&binary(), DEFS).await?;
    session.process.kill().await?;
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            session.diagnostics(1, "return host")
        )
        .await?
        .is_err()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0"]
async fn live_signature() -> Result<()> {
    let mut session = Session::start(&binary(), DEFS).await?;
    let text = "local function scale(value: number, gain: number) return value * gain end\nreturn scale(2, 3)";
    let at = Caret {
        line: 1,
        column: "return scale(2, ".len(),
    };
    let label = session.signature(1, text, at).await?;
    assert!(
        label.contains("gain") && label.contains("number"),
        "{label}"
    );
    session.shutdown().await
}

#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0"]
async fn live_local_definition() -> Result<()> {
    let mut session = Session::start(&binary(), DEFS).await?;
    let text = "local gain = 2\nreturn gain";
    let at = Caret { line: 1, column: 9 };
    assert_eq!(
        session.definition(1, text, at).await?,
        Some(Caret { line: 0, column: 6 })
    );
    assert_eq!(
        session
            .definition(
                1,
                "return host.fir",
                Caret {
                    line: 0,
                    column: 13
                }
            )
            .await?,
        None
    );
    session.shutdown().await
}

fn binary() -> PathBuf {
    std::env::var_os("NUMASS_LUAU_LSP")
        .expect("absolute path to luau-lsp")
        .into()
}

#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0"]
async fn live_completion() -> Result<()> {
    let mut session = Session::start(&binary(), DEFS).await?;
    for (id, text, label) in [
        (1, "return host.fi", "fir"),
        (1, "return static_params.h", "hv"),
        (2, "local channel: Channel; return channel.s", "samples"),
    ] {
        let caret = Caret {
            line: 0,
            column: text.len(),
        };
        let items = session.complete(id, text, caret).await?;
        assert!(
            items.iter().any(|item| item.label == label),
            "{text}: {items:?}"
        );
    }
    session.shutdown().await
}
