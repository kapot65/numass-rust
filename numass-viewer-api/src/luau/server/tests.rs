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
    assert!(
        value.contains("number") && value.contains("вольтах"),
        "{value}"
    );
    session.shutdown().await
}

#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0"]
async fn live_full_lists() -> Result<()> {
    let mut session = Session::start(&binary(), DEFS).await?;
    let invalid = (0..20)
        .map(|i| format!("local x{i}: number = 'bad'\n"))
        .collect::<String>();
    let errors = session.diagnostics(1, &invalid).await?;
    let fields = (0..20)
        .map(|i| format!("field{i} = 1, "))
        .collect::<String>();
    let text = format!("local t = {{{fields}}}\nreturn t.");
    let at = Caret {
        line: 1,
        column: "return t.".len(),
    };
    let Answer::Completions(items) = session.query(2, Query::Complete, &text, at).await? else {
        panic!("Expected completions");
    };
    session.shutdown().await?;
    assert_eq!(
        (errors.iter().filter(|d| !d.warning).count(), items.len()),
        (20, 20)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0"]
async fn live_diagnostics_clear_after_fix() -> Result<()> {
    let mut session = Session::start(&binary(), DEFS).await?;
    let invalid = "return function(c: Channel)\r\n host.fir(c, 'я😀', 2, 3)\r\nend";
    let at = Caret { line: 0, column: 0 };
    let Answer::Diagnostics(errors) = session.query(4, Query::Diagnostics, invalid, at).await?
    else {
        panic!("Expected diagnostics");
    };
    assert!(
        errors.iter().any(|d| {
            !d.warning
                && !d.message.is_empty()
                && d.from
                    == (Caret {
                        line: 1,
                        column: " host.fir(c, ".len(),
                    })
                && d.to
                    == (Caret {
                        line: 1,
                        column: " host.fir(c, 'я😀'".len(),
                    })
        }),
        "{errors:?}"
    );
    let warnings = session.diagnostics(4, "local unused = 1\nreturn 2").await?;
    assert!(warnings.iter().any(|d| d.warning), "{warnings:?}");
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
    let path = session._workspace.path().to_owned();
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
    let Answer::Signature(Some(sig)) = session.query(1, Query::Signature, text, at).await? else {
        panic!("Expected signature");
    };
    assert!(sig.label.contains("gain: number"), "{sig:?}");
    assert_eq!(sig.active.as_deref(), Some("gain: number"));
    let end = Caret {
        line: 1,
        column: "return scale(2, 3)".len(),
    };
    for column in [9, 12, end.column] {
        let outside = session
            .query(1, Query::Signature, text, Caret { column, ..end })
            .await?;
        assert!(
            matches!(outside, Answer::Signature(None)),
            "{column}: {outside:?}"
        );
    }
    let partial = "local c: Channel; host.fir(c, ";
    let at = Caret {
        line: 0,
        column: partial.len(),
    };
    let Answer::Signature(Some(sig)) = session.query(1, Query::Signature, partial, at).await?
    else {
        panic!("Expected host signature");
    };
    assert_eq!(sig.active.as_deref(), Some("left: number"), "{sig:?}");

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

#[cfg(feature = "server")]
#[tokio::test]
async fn web_checks_byte_limit_before_launch() {
    let text = "я".repeat(MAX_BYTES / 2 + 1);
    let result = web(Query::Diagnostics, text, Caret { line: 0, column: 0 }).await;
    assert_eq!(result.unwrap_err(), "Luau LSP: script exceeds 256 KiB");
}

#[test]
fn signature_uses_selected_overload_and_utf16_or_string_labels() {
    let signature = |label: serde_json::Value| {
        let help = serde_json::from_value(serde_json::json!({
            "activeSignature": 1, "activeParameter": 0,
            "signatures": [{"label":"other()"}, {
                "label":"f(😀, gain: number)", "activeParameter":1,
                "parameters":[{"label":"😀"}, {"label":label}]
            }]
        }))
        .unwrap();
        queries::signature_help(help).unwrap().active
    };
    assert_eq!(
        signature(serde_json::json!([6, 18])).as_deref(),
        Some("gain: number")
    );
    assert_eq!(
        signature(serde_json::json!("gain")).as_deref(),
        Some("gain")
    );
    for offsets in [[3, 4], [6, 99], [18, 6]] {
        assert_eq!(signature(serde_json::json!(offsets)), None);
    }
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
        let Answer::Completions(items) = session.query(id, Query::Complete, text, caret).await?
        else {
            panic!("Expected completions");
        };
        let selected = items
            .iter()
            .find(|item| item.label == label)
            .unwrap_or_else(|| panic!("{text}: {items:?}"));
        assert!(!selected.detail.is_empty(), "{selected:?}");
        assert!(!selected.documentation.is_empty(), "{selected:?}");
        if label == "fir" {
            assert!(selected.detail.contains("left: number"), "{selected:?}");
            assert!(
                selected.documentation.contains("FIR") && selected.documentation.contains("delay"),
                "{selected:?}"
            );
        }
    }
    session.shutdown().await
}
