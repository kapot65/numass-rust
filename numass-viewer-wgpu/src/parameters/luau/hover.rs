use super::{Action, ScriptContent};
use iced::{
    Element, Event, Point,
    advanced::Shell,
    mouse,
    time::{Duration, Instant},
    widget::{container, text, text_editor::Position},
    window,
};

const DELAY: Duration = Duration::from_millis(600);

pub(super) struct Tip {
    pub ticket: u64,
    pub point: Point,
    pub text: Option<String>,
}

impl Tip {
    pub fn receive(&mut self, info: String) {
        if info.is_empty() || info == "No hover information here" || info.contains("Luau LSP") {
            return;
        }
        self.text = Some(
            info.lines()
                .filter(|line| !line.trim().starts_with("```") && line.trim() != "---")
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }

    pub fn view(&self) -> Option<Element<'_, Action>> {
        Some(
            container(
                text(self.text.as_deref()?.trim())
                    .shaping(text::Shaping::Advanced)
                    .size(13)
                    .wrapping(text::Wrapping::WordOrGlyph),
            )
            .padding(10)
            .max_width(420)
            .style(container::bordered_box)
            .into(),
        )
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Symbol(Position),
    Diagnostic(usize),
}

#[derive(Default)]
pub(super) struct Tracker {
    target: Option<(usize, Target, Point)>,
    deadline: Option<Instant>,
    dragging: bool,
}

impl Tracker {
    pub fn update(
        &mut self,
        id: usize,
        content: &ScriptContent,
        diagnostics: &[numass_viewer_api::luau::Diagnostic],
        event: &Event,
        point: Option<Point>,
        shell: &mut Shell<'_, Action>,
    ) {
        let hit = |p| {
            content
                .diagnostic_at(p, diagnostics)
                .map(Target::Diagnostic)
                .or_else(|| content.symbol(p).map(Target::Symbol))
        };
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(_)) => self.dragging = true,
            Event::Mouse(mouse::Event::ButtonReleased(_))
            | Event::Window(window::Event::Unfocused) => self.dragging = false,
            Event::Mouse(mouse::Event::CursorMoved { .. }) if !self.dragging => {
                let target = point.and_then(|p| Some((id, hit(p)?, p)));
                if let (Some((old_id, old, _)), Some((_, new, _))) = (self.target, target)
                    && old_id == id
                    && old == new
                {
                    return;
                }
                self.clear(shell);
                if target.is_some() {
                    self.target = target;
                    let deadline = Instant::now() + DELAY;
                    self.deadline = Some(deadline);
                    shell.request_redraw_at(deadline);
                }
                return;
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                let Some((owner, at, anchor)) = self.target else {
                    return;
                };
                if owner != id || point.and_then(hit) != Some(at) {
                    self.clear(shell);
                } else if let Some(deadline) = self.deadline {
                    if *now < deadline {
                        shell.request_redraw_at(deadline);
                    } else {
                        self.deadline = None;
                        let action = match at {
                            Target::Symbol(at) => Action::HoverAt(at, anchor),
                            Target::Diagnostic(index) => Action::Explain(index, anchor),
                        };
                        shell.publish(action);
                    }
                }
                return;
            }
            Event::Mouse(mouse::Event::CursorLeft | mouse::Event::WheelScrolled { .. })
            | Event::Keyboard(_)
            | Event::InputMethod(_)
            | Event::Window(window::Event::Resized(_)) => {}
            _ => return,
        }
        self.clear(shell);
    }

    fn clear(&mut self, shell: &mut Shell<'_, Action>) {
        if let Some((_, _, _)) = self.target.take()
            && self.deadline.take().is_none()
        {
            shell.publish(Action::Leave);
        }
    }
}
