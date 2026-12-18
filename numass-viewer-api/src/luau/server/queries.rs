use super::*;

pub(super) fn signature_help(help: lsp::SignatureHelp) -> Option<Signature> {
    let index = help.active_signature.unwrap_or(0) as usize;
    let signature = help
        .signatures
        .get(index)
        .or_else(|| help.signatures.first())?;
    let label: String = signature.label.chars().take(2048).collect();
    let index = signature
        .active_parameter
        .or(help.active_parameter)
        .unwrap_or(0) as usize;
    let active = signature
        .parameters
        .as_ref()
        .and_then(|params| params.get(index))
        .and_then(|param| match &param.label {
            lsp::ParameterLabel::Simple(text) => Some(text.chars().take(2048).collect()),
            lsp::ParameterLabel::LabelOffsets([start, end]) => {
                // Signature offsets use UTF-16 even for UTF-8 documents.
                let units: Vec<_> = label.encode_utf16().collect();
                String::from_utf16(units.get(*start as usize..*end as usize)?).ok()
            }
        })
        .filter(|text| !text.is_empty());
    Some(Signature { label, active })
}

impl Session {
    pub async fn query(
        &mut self,
        id: usize,
        query: Query,
        text: &str,
        at: Caret,
    ) -> std::result::Result<Answer, &'static str> {
        check_size(text)?;
        match query {
            Query::Complete => self.complete(id, text, at).await.map(Answer::Completions),
            Query::Hover => self.hover(id, text, at).await.map(Answer::Info),
            Query::Signature => self.signature(id, text, at).await.map(Answer::Signature),
            Query::Definition => self
                .definition(id, text, at)
                .await
                .map(|target| match target {
                    Some(position) => {
                        Answer::Locations(vec![(position, "Go to definition".into())])
                    }
                    None => Answer::Info("No definition in this script".into()),
                }),
            Query::Diagnostics => self.diagnostics(id, text).await.map(Answer::Diagnostics),
        }
        .map_err(|_| {
            if self.check_defs().is_err() {
                "Luau LSP failed to load defs.d.luau"
            } else {
                "Luau LSP request failed; retry or use Check Luau."
            }
        })
    }
    fn at(&mut self, id: usize, text: &str, at: Caret) -> Result<lsp::TextDocumentPositionParams> {
        let position = Document {
            text,
            utf8: self.utf8,
        }
        .position(at)
        .ok_or("Invalid cursor")?;
        Ok(lsp::TextDocumentPositionParams::new(
            self.sync(id, text)?,
            position,
        ))
    }

    async fn signature(&mut self, id: usize, text: &str, at: Caret) -> Result<Option<Signature>> {
        let text_document_position_params = self.at(id, text, at)?;
        if !crate::luau::in_arguments(text, at) {
            return Ok(None);
        }
        let params = lsp::SignatureHelpParams {
            text_document_position_params,
            context: None,
            work_done_progress_params: Default::default(),
        };
        let result = self
            .server
            .request::<req::SignatureHelpRequest>(params)
            .await?;
        self.check_defs()?;
        Ok(result.and_then(signature_help))
    }

    pub(super) async fn definition(
        &mut self,
        id: usize,
        text: &str,
        at: Caret,
    ) -> Result<Option<Caret>> {
        use lsp::GotoDefinitionResponse::{Array, Link, Scalar};
        let position = self.at(id, text, at)?;
        let uri = position.text_document.uri.clone();
        let result = self
            .server
            .request::<req::GotoDefinition>(lsp::GotoDefinitionParams {
                text_document_position_params: position,
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            })
            .await?;
        self.check_defs()?;
        // Only navigate within this buffer; never open paths suggested by a child process.
        let start = match result {
            Some(Scalar(loc)) if loc.uri == uri => Some(loc.range.start),
            Some(Array(locs)) => locs
                .into_iter()
                .find(|loc| loc.uri == uri)
                .map(|loc| loc.range.start),
            Some(Link(links)) => links
                .into_iter()
                .find(|link| link.target_uri == uri)
                .map(|link| link.target_selection_range.start),
            _ => None,
        };
        let doc = Document {
            text,
            utf8: self.utf8,
        };
        Ok(start.and_then(|start| doc.caret(start)))
    }

    async fn complete(&mut self, id: usize, text: &str, at: Caret) -> Result<Vec<Suggestion>> {
        let doc = Document {
            text,
            utf8: self.utf8,
        };
        let text_document_position = self.at(id, text, at)?;
        let result = self
            .server
            .request::<req::Completion>(lsp::CompletionParams {
                text_document_position,
                context: None,
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            })
            .await?;
        self.check_defs()?;
        let items = match result {
            Some(lsp::CompletionResponse::Array(items)) => items,
            Some(lsp::CompletionResponse::List(list)) => list.items,
            None => vec![],
        };
        Ok(items
            .into_iter()
            .filter_map(|item| doc.suggestion(at, item))
            .collect())
    }

    fn check_defs(&self) -> Result<()> {
        if self.failed_defs.load(Ordering::Relaxed) {
            return Err("Failed to load defs.d.luau".into());
        }
        Ok(())
    }

    pub(super) async fn hover(&mut self, id: usize, text: &str, at: Caret) -> Result<String> {
        let text_document_position_params = self.at(id, text, at)?;
        let hover = self
            .server
            .request::<req::HoverRequest>(lsp::HoverParams {
                text_document_position_params,
                work_done_progress_params: Default::default(),
            })
            .await?;
        self.check_defs()?;
        let plain = |s| match s {
            lsp::MarkedString::String(s) => s,
            lsp::MarkedString::LanguageString(s) => s.value,
        };
        let value = match hover.map(|h| h.contents) {
            Some(lsp::HoverContents::Scalar(s)) => plain(s),
            Some(lsp::HoverContents::Array(parts)) => {
                parts.into_iter().map(plain).collect::<Vec<_>>().join("\n")
            }
            Some(lsp::HoverContents::Markup(s)) => s.value,
            None => "No hover information here".into(),
        };
        Ok(value.chars().take(2048).collect())
    }

    pub(super) async fn diagnostics(&mut self, id: usize, text: &str) -> Result<Vec<Diagnostic>> {
        let text_document = self.sync(id, text)?;
        let report = self
            .server
            .request::<req::DocumentDiagnosticRequest>(lsp::DocumentDiagnosticParams {
                text_document,
                identifier: None,
                previous_result_id: None,
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            })
            .await?;
        self.check_defs()?;
        let lsp::DocumentDiagnosticReportResult::Report(lsp::DocumentDiagnosticReport::Full(
            report,
        )) = report
        else {
            return Err("Expected a full diagnostic report".into());
        };
        let doc = Document {
            text,
            utf8: self.utf8,
        };
        report
            .full_document_diagnostic_report
            .items
            .into_iter()
            .map(|d| {
                let from = doc.caret(d.range.start).ok_or("Invalid diagnostic start")?;
                let to = doc.caret(d.range.end).ok_or("Invalid diagnostic end")?;
                if to.line < from.line || (to.line == from.line && to.column < from.column) {
                    return Err("Reversed diagnostic range".into());
                }
                Ok(Diagnostic {
                    from,
                    to,
                    message: d.message.chars().take(512).collect(),
                    warning: d
                        .severity
                        .is_some_and(|s| s != lsp::DiagnosticSeverity::ERROR),
                })
            })
            .collect()
    }
}
