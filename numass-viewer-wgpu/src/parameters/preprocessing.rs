use iced::{
    Alignment::Center,
    Element, Fill,
    widget::{button, column, keyed_column, row, slider, text},
};
use numass_processing::preprocess::{
    AVERAGE_SCRIPT, Baseline, FIR_CENTER, FIR_LEFT, FIR_RIGHT, HEAD_BINS, POINT_BASELINE_MAX,
    POINT_BASELINE_MIN, POINT_BASELINE_STEP, PreprocessStep,
};

use super::{
    Message, Parameters, StepAction,
    controls::{Choice, select},
    luau,
};

pub(super) struct StepEditor {
    pub id: usize,
    pub step: PreprocessStep,
    pub script: Option<luau::Editor>,
    expanded: bool,
}

impl StepEditor {
    pub fn new(id: usize, step: PreprocessStep) -> Self {
        let script = match &step {
            PreprocessStep::Script { source } => Some(luau::Editor::new(source)),
            _ => None,
        };
        Self {
            id,
            step,
            script,
            expanded: false,
        }
    }

    fn view(&self, index: usize, count: usize) -> Element<'_, Message> {
        let id = self.id;
        let action = move |a| Message::Step(id, a);
        let command = |label: &'static str, a, enabled: bool| {
            button(text(label).size(12))
                .padding([3, 5])
                .on_press_maybe(enabled.then(|| action(a)))
        };
        let title = match &self.step {
            PreprocessStep::Fir {
                left,
                center,
                right,
            } => format!("FIR {left}/{center}/{right}"),
            PreprocessStep::Baseline(Baseline::Constant(_)) => "Baseline const".into(),
            PreprocessStep::Baseline(Baseline::Head { bins }) => format!("Head: {bins} bins"),
            PreprocessStep::Baseline(Baseline::Point { min, max, step }) => {
                format!("Point: {min}..{max} by {step}")
            }
            PreprocessStep::Invert {} => "Invert".into(),
            PreprocessStep::Merge {} => "Merge".into(),
            PreprocessStep::Script { .. } => "Luau script".into(),
        };
        let indicator = if self.expanded { "-" } else { "+" };
        let header = row![
            button(text(format!("{indicator} {}. {title}", index + 1)).size(13))
                .padding([3, 5])
                .width(Fill)
                .style(button::secondary)
                .on_press(action(StepAction::Toggle)),
            command("Up", StepAction::Up, index > 0),
            command("Down", StepAction::Down, index + 1 < count),
            command("Remove", StepAction::Remove, true),
        ]
        .align_y(Center)
        .spacing(3);
        let mut fields = column![header].spacing(5);
        if self.expanded {
            if let Some(script) = &self.script {
                fields = fields.push(
                    script
                        .view(id, false)
                        .map(move |action| Message::Luau(id, action)),
                );
            } else {
                let detail = match self.step {
                    PreprocessStep::Fir { .. } => {
                        "Subtract the left wing from the right, skipping the center. The window adds channel delay."
                    }
                    PreprocessStep::Baseline(Baseline::Head { .. }) => {
                        "Subtract the mean of the first samples, or the entire frame if shorter."
                    }
                    PreprocessStep::Baseline(Baseline::Point { .. }) => {
                        "Subtract each channel's histogram peak over all frames processed so far, in [min, max)."
                    }
                    PreprocessStep::Baseline(Baseline::Constant(_)) => {
                        "Subtract a fixed value from each detector channel."
                    }
                    PreprocessStep::Invert {} => "Multiply every sample by -1.",
                    PreprocessStep::Merge {} => {
                        "Sum channels sample by sample under the lowest channel ID."
                    }
                    PreprocessStep::Script { .. } => unreachable!(),
                };
                fields = fields.push(text(detail).size(12));
                let numeric =
                    |label: String,
                     value: f32,
                     range: std::ops::RangeInclusive<f32>,
                     step: f32,
                     change: Box<dyn Fn(f32) -> StepAction>| {
                        row![
                            text(label).size(13).width(52),
                            slider(range, value, move |v| action(change(v))).step(step),
                            text(format!("{value:.2}"))
                                .size(13)
                                .width(58)
                                .align_x(iced::Right),
                        ]
                        .align_y(Center)
                        .spacing(4)
                    };
                let integer = |label: &'static str, value, range, change: fn(u16) -> StepAction| {
                    row![
                        text(label).size(13).width(52),
                        slider(range, value, move |v| action(change(v))),
                        text(value).size(13).width(32).align_x(iced::Right),
                    ]
                    .align_y(Center)
                    .spacing(4)
                };
                match &self.step {
                    PreprocessStep::Fir {
                        left,
                        center,
                        right,
                    } => {
                        fields = fields
                            .push(integer("Left", *left, 0..=32, StepAction::Left))
                            .push(integer("Center", *center, 0..=32, StepAction::Center))
                            .push(integer("Right", *right, 0..=32, StepAction::Right));
                    }
                    PreprocessStep::Baseline(Baseline::Head { bins }) => {
                        fields = fields.push(integer("Bins", *bins, 1..=200, StepAction::Bins));
                    }
                    PreprocessStep::Baseline(Baseline::Point { min, max, step }) => {
                        fields = fields
                            .push(numeric(
                                "Min".into(),
                                *min,
                                -200.0..=800.0,
                                0.05,
                                Box::new(StepAction::Min),
                            ))
                            .push(numeric(
                                "Max".into(),
                                *max,
                                -200.0..=800.0,
                                0.05,
                                Box::new(StepAction::Max),
                            ))
                            .push(numeric(
                                "Step".into(),
                                *step,
                                0.05..=20.0,
                                0.05,
                                Box::new(StepAction::Width),
                            ));
                    }
                    PreprocessStep::Baseline(Baseline::Constant(values)) => {
                        for (channel, &value) in values.iter().enumerate() {
                            fields = fields.push(numeric(
                                format!("ch {}", channel + 1),
                                value,
                                -500.0..=2000.0,
                                0.01,
                                Box::new(move |v| StepAction::Channel(channel, v)),
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        fields.into()
    }
}

impl Parameters {
    pub(super) fn update_luau(&mut self, id: usize, action: luau::Action) -> iced::Task<Message> {
        let Some(row) = self.steps.iter_mut().find(|row| row.id == id) else {
            return iced::Task::none();
        };
        let (Some(editor), PreprocessStep::Script { source }) = (&mut row.script, &mut row.step)
        else {
            return iced::Task::none();
        };
        match action {
            luau::Action::Expand => {
                self.expanded_script = Some(id);
                return iced::Task::none();
            }
            luau::Action::Collapse => {
                self.expanded_script = None;
                return iced::Task::none();
            }
            _ => {}
        }
        let (task, changed) = editor.update(id, source, action, &mut self.luau);
        if changed {
            self.json_error = None;
        }
        task.map(move |action| Message::Luau(id, action))
    }

    pub(super) fn add_step(&mut self, step: PreprocessStep) {
        self.steps.push(StepEditor::new(self.next_id, step));
        self.next_id += 1;
    }

    pub(super) fn update_step(&mut self, id: usize, action: StepAction) {
        let Some(index) = self.steps.iter().position(|row| row.id == id) else {
            return;
        };
        let row = &mut self.steps[index];
        match action {
            StepAction::Toggle => row.expanded = !row.expanded,
            StepAction::Up => {
                if index > 0 {
                    self.steps.swap(index, index - 1);
                }
            }
            StepAction::Down => {
                if index + 1 < self.steps.len() {
                    self.steps.swap(index, index + 1);
                }
            }
            StepAction::Remove => {
                if self.expanded_script == Some(id) {
                    self.expanded_script = None;
                }
                self.steps.remove(index);
            }
            edit => match (&mut row.step, edit) {
                (PreprocessStep::Fir { left, .. }, StepAction::Left(v)) => *left = v,
                (PreprocessStep::Fir { center, .. }, StepAction::Center(v)) => *center = v,
                (PreprocessStep::Fir { right, .. }, StepAction::Right(v)) => *right = v,
                (PreprocessStep::Baseline(Baseline::Head { bins }), StepAction::Bins(v)) => {
                    *bins = v
                }
                (PreprocessStep::Baseline(Baseline::Point { min, .. }), StepAction::Min(v)) => {
                    *min = v
                }
                (PreprocessStep::Baseline(Baseline::Point { max, .. }), StepAction::Max(v)) => {
                    *max = v
                }
                (PreprocessStep::Baseline(Baseline::Point { step, .. }), StepAction::Width(v)) => {
                    *step = v
                }
                (
                    PreprocessStep::Baseline(Baseline::Constant(values)),
                    StepAction::Channel(i, v),
                ) => {
                    if let Some(value) = values.get_mut(i) {
                        *value = v;
                    }
                }
                _ => {}
            },
        }
    }

    pub(super) fn steps_view(&self) -> Element<'_, Message> {
        let rows = keyed_column(
            self.steps
                .iter()
                .enumerate()
                .map(|(index, row)| (row.id, row.view(index, self.steps.len()))),
        )
        .spacing(6);
        column![
            rows,
            select(
                step_options(),
                |_| false,
                "+ Add preprocessing step",
                Message::AddStep
            )
        ]
        .spacing(6)
        .into()
    }
}

pub(super) fn step_options() -> [Choice<PreprocessStep>; 7] {
    use PreprocessStep::{Fir, Invert, Merge, Script};
    [
        Choice(
            "FIR",
            Fir {
                left: FIR_LEFT,
                center: FIR_CENTER,
                right: FIR_RIGHT,
            },
        ),
        Choice(
            "Baseline head",
            PreprocessStep::Baseline(Baseline::Head { bins: HEAD_BINS }),
        ),
        Choice(
            "Baseline point",
            PreprocessStep::Baseline(Baseline::Point {
                min: POINT_BASELINE_MIN,
                max: POINT_BASELINE_MAX,
                step: POINT_BASELINE_STEP,
            }),
        ),
        Choice(
            "Baseline const",
            PreprocessStep::Baseline(Baseline::Constant([0.0; 7])),
        ),
        Choice("Invert", Invert {}),
        Choice("Merge", Merge {}),
        Choice(
            "Luau script",
            Script {
                source: AVERAGE_SCRIPT.into(),
            },
        ),
    ]
}
