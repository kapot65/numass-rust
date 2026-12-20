//! Editable draft. The parent takes an owned snapshot on Apply.
use iced::widget::text_editor;
use numass_processing::preprocess::{Baseline, PreprocessStep};
use numass_processing::{
    histogram::{HistogramParams, MAX_BINS},
    postprocess::PostProcessStep,
    preprocess::PreprocessParams,
    process::Algorithm,
    viewer::ViewerState,
};

mod controls;
mod editors;
mod luau;
mod preprocessing;
use editors::JsonDraft;
use preprocessing::StepEditor;
#[cfg(test)]
mod tests;

pub struct Parameters {
    state: ViewerState,
    min: String,
    max: String,
    bins: String,
    steps: Vec<StepEditor>,
    expanded_script: Option<usize>,
    next_id: usize,
    luau: luau::Client,
    json: Option<JsonDraft>,
    json_error: Option<String>,
}

impl Default for Parameters {
    fn default() -> Self {
        Self::from_state(ViewerState::default(), 0, Vec::new())
    }
}

#[derive(Debug, Clone)]
pub enum StepAction {
    Toggle,
    Left(u16),
    Center(u16),
    Right(u16),
    Bins(u16),
    Min(f32),
    Max(f32),
    Width(f32),
    Channel(usize, f32),
    Up,
    Down,
    Remove,
}

#[derive(Debug, Clone)]
pub enum Message {
    Luau(usize, luau::Action),
    Step(usize, StepAction),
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
    AddStep(PreprocessStep),
    OpenJson,
    Json(text_editor::Action),
    UseJson,
    CancelJson,
}

impl Message {
    pub fn edits_frame(&self) -> bool {
        match self {
            Self::Luau(_, luau::Action::Edit(action)) | Self::Json(action) => action.is_edit(),
            Self::Luau(_, luau::Action::Choose(..)) => true,
            Self::Luau(..)
            | Self::Step(_, StepAction::Toggle)
            | Self::Min(_)
            | Self::Max(_)
            | Self::Bins(_)
            | Self::OpenJson
            | Self::UseJson => false,
            _ => true,
        }
    }
}

impl Parameters {
    fn from_state(
        mut state: ViewerState,
        mut next_id: usize,
        mut previous: Vec<StepEditor>,
    ) -> Self {
        // Keep the ordered drafts as the only source of waveform steps until Apply.
        let steps = std::mem::take(&mut state.preprocess.steps)
            .into_iter()
            .map(|step| {
                let id = next_id;
                next_id += 1;
                // Consume each matching document once, even for duplicate scripts.
                if matches!(step, PreprocessStep::Script { .. })
                    && let Some(index) = previous.iter().position(|row| row.step == step)
                {
                    let mut row = previous.remove(index);
                    row.id = id;
                    row
                } else {
                    StepEditor::new(id, step)
                }
            })
            .collect();
        Self {
            next_id,
            expanded_script: None,
            luau: Default::default(),
            steps,
            json: None,
            json_error: None,
            min: state.histogram.range.start.to_string(),
            max: state.histogram.range.end.to_string(),
            bins: state.histogram.bins.to_string(),
            state,
        }
    }

    /// Restore the caller's applied snapshot. Fresh row IDs fence off queued LSP replies.
    pub fn reset(&mut self, state: ViewerState) {
        *self = Self {
            luau: std::mem::take(&mut self.luau),
            ..Self::from_state(state, self.next_id, std::mem::take(&mut self.steps))
        };
    }

    pub fn update(&mut self, msg: Message) -> iced::Task<Message> {
        if !matches!(msg, Message::Luau(..)) {
            self.json_error = None;
        }
        match msg {
            Message::Luau(id, action) => return self.update_luau(id, action),
            Message::Step(id, action) => self.update_step(id, action),
            Message::AddStep(step) => self.add_step(step),
            Message::OpenJson => {
                let result = self.settings().and_then(|state| {
                    serde_json::to_string_pretty(&state).map_err(|e| e.to_string())
                });
                match result {
                    Ok(source) => self.json = Some(JsonDraft::new(&source)),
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
                Ok(state) => self.reset(state),
                Err(error) => self.json_error = Some(error),
            },

            Message::Min(value) => self.min = value,
            Message::Max(value) => self.max = value,
            Message::Bins(value) => self.bins = value,
            Message::Algorithm(value) => self.state.process.algorithm = value,
            Message::Kev(value) => self.state.process.convert_to_kev = value,
            Message::Preprocess(value) => {
                self.state.preprocess.timestamps = value.timestamps;
                self.expanded_script = None;
                self.steps.clear();
                for step in value.steps {
                    self.add_step(step);
                }
            }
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
        iced::Task::none()
    }

    /// Compare the active draft without cloning scripts or running Apply validation.
    pub fn differs_from(&self, applied: &ViewerState) -> bool {
        if let Some(json) = &self.json {
            return json.parsed().as_ref() != Ok(applied);
        }
        self.histogram().as_ref() != Ok(&applied.histogram)
            || self.state.changed != applied.changed
            || self.state.process != applied.process
            || self.state.post_process != applied.post_process
            || self.state.preprocess.timestamps != applied.preprocess.timestamps
            || self
                .steps
                .iter()
                .map(|row| &row.step)
                .ne(&applied.preprocess.steps)
    }

    fn histogram(&self) -> Result<HistogramParams, &'static str> {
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
        let bins = self
            .bins
            .trim()
            .parse()
            .map_err(|_| "Invalid histogram bin count")?;
        Ok(HistogramParams {
            range: min..max,
            bins,
        })
    }

    fn fields(&self) -> Result<ViewerState, String> {
        let mut state = self.frame_fields();
        state.histogram = self.histogram()?;
        Ok(state)
    }

    pub fn has_luau(&self) -> bool {
        if let Some(json) = &self.json {
            return json.parsed().as_ref().is_ok_and(|state| {
                state
                    .preprocess
                    .steps
                    .iter()
                    .any(|step| matches!(step, PreprocessStep::Script { .. }))
            });
        }
        self.steps.iter().any(|row| row.script.is_some())
    }

    fn frame_fields(&self) -> ViewerState {
        let mut state = self.state.clone();
        state.preprocess.steps = self.steps.iter().map(|row| row.step.clone()).collect();
        state
    }

    // Histogram inputs have no effect on a single frame. Type-check scripts only
    // on explicit requests, not while editing or navigating.
    pub fn frame_settings(&self, check_scripts: bool) -> Result<ViewerState, String> {
        let state = if let Some(json) = &self.json {
            json.parsed().clone()?
        } else {
            self.frame_fields()
        };
        Self::validate_steps(&state, check_scripts)?;
        Ok(state)
    }

    pub fn settings(&self) -> Result<ViewerState, String> {
        let state = match &self.json {
            Some(json) => json.parsed().clone()?,
            None => self.fields()?,
        };
        let range = &state.histogram.range;
        if !range.start.is_finite() || !range.end.is_finite() || range.start >= range.end {
            return Err("Histogram limits must be finite with min < max".into());
        }
        if !(1..=MAX_BINS).contains(&state.histogram.bins) {
            return Err(format!("Histogram bins must be in 1..={MAX_BINS}"));
        }
        Self::validate_steps(&state, true)?;
        Ok(state)
    }

    fn validate_steps(state: &ViewerState, check_scripts: bool) -> Result<(), String> {
        for (index, step) in state.preprocess.steps.iter().enumerate() {
            let number = index + 1;
            match step {
                PreprocessStep::Fir {
                    left: 0,
                    center: 1..,
                    right: 0,
                } => {
                    return Err(format!(
                        "FIR step {number}: at least one wing must be nonzero"
                    ));
                }
                PreprocessStep::Baseline(Baseline::Point { min, max, step })
                    if min >= max || *step <= 0.0 =>
                {
                    return Err(format!(
                        "Baseline step {number}: min < max and step > 0 required"
                    ));
                }
                PreprocessStep::Script { source } if check_scripts => {
                    luau::check(source).map_err(|error| format!("Luau step {number}: {error}"))?
                }
                _ => {}
            }
        }
        Ok(())
    }
}
