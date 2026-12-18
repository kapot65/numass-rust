mod queries;
#[cfg(feature = "server")]
mod sandbox;
#[cfg(any(test, feature = "server"))]
use super::DEFS;
use super::{
    Answer, Caret, Diagnostic, MAX_BYTES, Query, Signature, Suggestion, document::Document,
};
use async_lsp::{
    MainLoop, ServerSocket,
    lsp_types::{self as lsp, notification as note, request as req},
    router::Router,
};
#[cfg(feature = "server")]
pub use sandbox::web;

use std::{
    ops::ControlFlow,
    path::Path,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tempfile::TempDir;
use tokio::process::{Child, Command};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
fn check_size(text: &str) -> std::result::Result<(), &'static str> {
    if text.len() > MAX_BYTES {
        return Err("Luau LSP: script exceeds 256 KiB");
    }
    Ok(())
}
const SETTINGS: &str = r#"{
    "luau-lsp.platform.type": "standard",
    "luau-lsp.sourcemap.enabled": false,
    "luau-lsp.index.enabled": false,
    "luau-lsp.plugins.enabled": false,
    "luau-lsp.completion.imports.enabled": false,
    "luau-lsp.completion.addParentheses": false
}"#;

pub struct Session {
    process: Child,
    server: ServerSocket,
    _workspace: TempDir,
    root: lsp::Url,
    failed_defs: Arc<AtomicBool>,
    utf8: bool,
    incremental: bool,
    open: Option<lsp::VersionedTextDocumentIdentifier>,
    end: lsp::Position,
}

impl Session {
    pub async fn start(binary: &Path, defs: &str) -> Result<Self> {
        if !binary.is_absolute() {
            return Err("Expected absolute luau-lsp path".into());
        }
        let workspace = Self::workspace(defs)?;
        let root = workspace.path().to_owned();
        Self::launch(Command::new(binary), workspace, &root).await
    }

    fn workspace(defs: &str) -> Result<TempDir> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("numass-luau-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let workspace = builder.tempdir()?;
        let root = workspace.path();
        std::fs::write(root.join("defs.d.luau"), defs)?;
        std::fs::write(root.join("settings.json"), SETTINGS)?;
        std::fs::write(root.join(".luaurc"), r#"{"languageMode":"strict"}"#)?;
        Ok(workspace)
    }

    async fn launch(mut command: Command, workspace: TempDir, visible_root: &Path) -> Result<Self> {
        let root =
            lsp::Url::from_directory_path(visible_root).map_err(|_| "Invalid Luau workspace")?;
        let mut process = command
            .env_clear()
            .current_dir(workspace.path())
            .args([
                "lsp",
                "--definitions:@numass=defs.d.luau",
                "--settings=settings.json",
                "--base-luaurc=.luaurc",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let stdout = process.stdout.take().ok_or("Missing stdout")?.compat();
        let stdin = process.stdin.take().ok_or("Missing stdin")?.compat_write();
        let failed_defs = Arc::new(AtomicBool::new(false));
        let (main, server) = MainLoop::new_client(|_| {
            let mut router = Router::new(failed_defs.clone());
            router
                .notification::<note::PublishDiagnostics>(|failed, p| {
                    if p.uri.path().ends_with("/defs.d.luau") && !p.diagnostics.is_empty() {
                        failed.store(true, Ordering::Relaxed);
                    }
                    ControlFlow::Continue(())
                })
                .notification::<note::ShowMessage>(|failed, p| {
                    if p.typ == lsp::MessageType::ERROR && p.message.contains("definitions") {
                        failed.store(true, Ordering::Relaxed);
                    }
                    ControlFlow::Continue(())
                })
                .unhandled_notification(|_, _| ControlFlow::Continue(()));
            router
        });
        tokio::spawn(main.run_buffered(stdout, stdin));
        let capabilities = server
            .request::<req::Initialize>(lsp::InitializeParams {
                workspace_folders: Some(vec![lsp::WorkspaceFolder {
                    uri: root.clone(),
                    name: "Luau".into(),
                }]),
                capabilities: lsp::ClientCapabilities {
                    general: Some(lsp::GeneralClientCapabilities {
                        position_encodings: Some(vec![
                            lsp::PositionEncodingKind::UTF8,
                            lsp::PositionEncodingKind::UTF16,
                        ]),
                        ..Default::default()
                    }),
                    text_document: Some(lsp::TextDocumentClientCapabilities {
                        diagnostic: Some(Default::default()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                ..Default::default()
            })
            .await?
            .capabilities;
        let utf8 = match capabilities.position_encoding {
            Some(kind) if kind == lsp::PositionEncodingKind::UTF8 => true,
            Some(kind) if kind != lsp::PositionEncodingKind::UTF16 => {
                return Err("Unsupported position encoding".into());
            }
            _ => false,
        };
        let sync = match capabilities.text_document_sync {
            Some(lsp::TextDocumentSyncCapability::Options(options)) => options.change,
            Some(lsp::TextDocumentSyncCapability::Kind(kind)) => Some(kind),
            None => None,
        };
        server.notify::<note::Initialized>(lsp::InitializedParams {})?;
        Ok(Self {
            process,
            server,
            _workspace: workspace,
            root,
            failed_defs,
            utf8,
            incremental: sync == Some(lsp::TextDocumentSyncKind::INCREMENTAL),
            open: None,
            end: lsp::Position::default(),
        })
    }

    fn close(&mut self) -> Result<()> {
        if let Some(old) = self.open.take() {
            self.server
                .notify::<note::DidCloseTextDocument>(lsp::DidCloseTextDocumentParams {
                    text_document: lsp::TextDocumentIdentifier::new(old.uri),
                })?;
        }
        Ok(())
    }

    // Only the last explicitly queried buffer is open. Replace exactly the last sent range.
    fn sync(&mut self, id: usize, text: &str) -> Result<lsp::TextDocumentIdentifier> {
        let uri = self.root.join(&format!("step-{id}.luau"))?;
        if let Some(open) = &mut self.open
            && open.uri == uri
        {
            open.version += 1;
            self.server.notify::<note::DidChangeTextDocument>(
                lsp::DidChangeTextDocumentParams {
                    text_document: open.clone(),
                    content_changes: vec![lsp::TextDocumentContentChangeEvent {
                        range: self
                            .incremental
                            .then(|| lsp::Range::new(lsp::Position::default(), self.end)),
                        range_length: None,
                        text: text.into(),
                    }],
                },
            )?;
        } else {
            self.close()?;
            self.server
                .notify::<note::DidOpenTextDocument>(lsp::DidOpenTextDocumentParams {
                    text_document: lsp::TextDocumentItem::new(
                        uri.clone(),
                        "luau".into(),
                        1,
                        text.into(),
                    ),
                })?;
            self.open = Some(lsp::VersionedTextDocumentIdentifier::new(uri.clone(), 1));
        }
        let last = text.rsplit('\n').next().unwrap_or_default();
        self.end = lsp::Position::new(
            text.matches('\n').count() as u32,
            if self.utf8 {
                last.len()
            } else {
                last.encode_utf16().count()
            } as u32,
        );
        Ok(lsp::TextDocumentIdentifier::new(uri))
    }

    pub async fn shutdown(mut self) -> Result<()> {
        self.close()?;
        self.server.request::<req::Shutdown>(()).await?;
        self.server.notify::<note::Exit>(())?;
        self.process.wait().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
