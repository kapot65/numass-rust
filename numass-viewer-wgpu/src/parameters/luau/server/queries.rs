use super::*;

impl Session {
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

    pub async fn signature(&mut self, id: usize, text: &str, at: Caret) -> Result<String> {
        let params = lsp::SignatureHelpParams {
            text_document_position_params: self.at(id, text, at)?,
            context: None,
            work_done_progress_params: Default::default(),
        };
        let result = self
            .server
            .request::<req::SignatureHelpRequest>(params)
            .await?;
        self.check_defs()?;
        let label = result.and_then(|help| {
            let index = help.active_signature.unwrap_or(0) as usize;
            help.signatures
                .get(index)
                .or_else(|| help.signatures.first())
                .map(|signature| signature.label.chars().take(2048).collect())
        });
        Ok(label.unwrap_or_else(|| "No call signature here".into()))
    }

    pub async fn definition(&mut self, id: usize, text: &str, at: Caret) -> Result<Option<Caret>> {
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
    pub async fn complete(&mut self, id: usize, text: &str, at: Caret) -> Result<Vec<Suggestion>> {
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
            .take(12)
            .collect())
    }

    pub(in crate::parameters::luau) fn check_defs(&self) -> Result<()> {
        if self.failed_defs.load(Ordering::Relaxed) {
            return Err("Failed to load defs.d.luau".into());
        }
        Ok(())
    }

    pub async fn hover(&mut self, id: usize, text: &str, at: Caret) -> Result<String> {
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

    pub async fn diagnostics(&mut self, id: usize, text: &str) -> Result<Vec<(Caret, String)>> {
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
            .take(12)
            .map(|d| {
                let at = doc
                    .caret(d.range.start)
                    .ok_or("Invalid diagnostic location")?;
                Ok((at, d.message.chars().take(512).collect()))
            })
            .collect()
    }
}
