//! Editable draft. The parent takes an owned snapshot on Apply.
use iced::widget::text_editor;
use numass_processing::{
    histogram::MAX_BINS, postprocess::PostProcessStep, preprocess::PreprocessParams,
    process::Algorithm, viewer::ViewerState,
};
use numass_processing::{preprocess::PreprocessStep, script::typecheck_script};

mod controls;
mod editors;
#[cfg(test)]
mod tests;

pub struct Parameters {
    state: ViewerState,
    min: String,
    max: String,
    bins: String,
    script_enabled: bool,
    script: text_editor::Content,
    diagnostic: Option<Result<(), String>>,
    json: Option<text_editor::Content>,
    json_error: Option<String>,
}

impl Default for Parameters {
    fn default() -> Self {
        Self::from_state(ViewerState::default())
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Min(String),
    Max(String),
    Bins(String),
    Algorithm(Algorithm),
    Kev(bool),
    Preprocess(PreprocessParams),
    Repair(bool),
    DropDuplicates(bool),
    Append(PostProcessStep),
    Remove(usize),
    EnableScript(bool),
    Script(text_editor::Action),
    CheckScript,
    OpenJson,
    Json(text_editor::Action),
    UseJson,
    CancelJson,
}

impl Parameters {
    fn from_state(state: ViewerState) -> Self {
        Self {
            script_enabled: false,
            script: text_editor::Content::with_text("return function(frame: Frame)\n\nend"),
            json: None,
            json_error: None,
            diagnostic: None,
            min: state.histogram.range.start.to_string(),
            max: state.histogram.range.end.to_string(),
            bins: state.histogram.bins.to_string(),
            state,
        }
    }

    pub fn update(&mut self, msg: Message) {
        self.json_error = None;
        match msg {
            Message::OpenJson => {
                let result = self.settings().and_then(|state| {
                    serde_json::to_string_pretty(&state).map_err(|e| e.to_string())
                });
                match result {
                    Ok(source) => self.json = Some(text_editor::Content::with_text(&source)),
                    Err(error) => self.json_error = Some(error),
                }
            }
            Message::Json(action) => {
                if let Some(content) = &mut self.json {
                    content.perform(action);
                }
            }
            Message::CancelJson => self.json = None,
            Message::UseJson => match self.settings() {
                Ok(state) => {
                    // Only the last script belongs to the simple editor. Earlier steps stay in order.
                    let mut fields = Self::from_state(state);
                    if let Some(PreprocessStep::Script { source }) =
                        fields.state.preprocess.steps.last()
                    {
                        fields.script = text_editor::Content::with_text(source);
                        fields.script_enabled = true;
                        fields.state.preprocess.steps.pop();
                    } else {
                        fields.script = std::mem::take(&mut self.script);
                    }
                    *self = fields;
                }
                Err(error) => self.json_error = Some(error),
            },
            Message::EnableScript(enabled) => self.script_enabled = enabled,
            Message::Script(action) => {
                if action.is_edit() {
                    self.diagnostic = None;
                }
                self.script.perform(action);
            }
            Message::CheckScript => self.diagnostic = Some(check_script(&self.script.text())),
            Message::Min(value) => self.min = value,
            Message::Max(value) => self.max = value,
            Message::Bins(value) => self.bins = value,
            Message::Algorithm(value) => self.state.process.algorithm = value,
            Message::Kev(value) => self.state.process.convert_to_kev = value,
            Message::Preprocess(value) => self.state.preprocess = value,
            Message::Repair(value) => self.state.preprocess.timestamps.repair = value,
            Message::DropDuplicates(value) => {
                self.state.preprocess.timestamps.drop_duplicates = value
            }
            Message::Append(step) => self.state.post_process.steps.push(step),
            Message::Remove(index) => {
                let steps = &mut self.state.post_process.steps;
                if index < steps.len() {
                    steps.remove(index);
                }
            }
        }
    }

    fn fields(&self) -> Result<ViewerState, String> {
        let mut state = self.state.clone();
        if self.script_enabled {
            state.preprocess.steps.push(PreprocessStep::Script {
                source: self.script.text(),
            });
        }
        let min = self
            .min
            .trim()
            .parse()
            .map_err(|_| "Invalid histogram minimum")?;
        let max = self
            .max
            .trim()
            .parse()
            .map_err(|_| "Invalid histogram maximum")?;
        state.histogram.range = min..max;
        state.histogram.bins = self
            .bins
            .trim()
            .parse()
            .map_err(|_| "Invalid histogram bin count")?;
        Ok(state)
    }

    pub fn settings(&self) -> Result<ViewerState, String> {
        let state = match &self.json {
            Some(content) => {
                serde_json::from_str(&content.text()).map_err(|e| format!("Settings JSON: {e}"))?
            }
            None => self.fields()?,
        };
        let range = &state.histogram.range;
        if !range.start.is_finite() || !range.end.is_finite() || range.start >= range.end {
            return Err("Histogram limits must be finite with min < max".into());
        }
        if !(1..=MAX_BINS).contains(&state.histogram.bins) {
            return Err(format!("Histogram bins must be in 1..={MAX_BINS}"));
        }
        for (index, step) in state.preprocess.steps.iter().enumerate() {
            if let PreprocessStep::Script { source } = step {
                check_script(source)
                    .map_err(|error| format!("Luau step {}: {error}", index + 1))?;
            }
        }
        Ok(state)
    }
}

fn check_script(source: &str) -> Result<(), String> {
    if source.trim().is_empty() {
        return Err("Provide a function that accepts a frame".into());
    }
    typecheck_script(source)
}
