use super::{Action, Query, next_ticket};
use iced::{
    Element,
    advanced::Shell,
    time::{Duration, Instant},
    widget::{column, container, text},
};
use numass_viewer_api::luau::{Answer, Diagnostic, Signature};

#[derive(Default)]
pub(super) struct Hints {
    pub diagnostics: Vec<Diagnostic>,
    pub signature: Option<Signature>,
    check: Pending,
    retries: u32,
    call: Pending,
}

#[derive(Default)]
struct Pending {
    ticket: u64,
    due: Option<Instant>,
}

impl Pending {
    fn schedule(&mut self, due: Instant) {
        self.ticket = next_ticket();
        self.due = Some(due);
    }

    fn poll(&self, now: Instant, query: Query, shell: &mut Shell<'_, Action>) {
        if let Some(due) = self.due {
            if now >= due {
                shell.publish(Action::Due(query, self.ticket));
            } else {
                shell.request_redraw_at(due);
            }
        }
    }
}

impl Hints {
    pub fn changed(&mut self, edit: bool, now: Instant) {
        if edit {
            self.diagnostics.clear();
            self.retries = 0;
            self.check.schedule(now + Duration::from_millis(500));
        }
        // Web requests start a sandbox per query. Wait for a pause there;
        // the persistent native session can update during continuous typing.
        let due = if cfg!(target_arch = "wasm32") {
            now + Duration::from_millis(220)
        } else {
            self.call.due.unwrap_or(now + Duration::from_millis(90))
        };
        self.call.schedule(due);
    }

    pub fn poll(&self, now: Instant, shell: &mut Shell<'_, Action>) {
        self.call.poll(now, Query::Signature, shell);
        self.check.poll(now, Query::Diagnostics, shell);
    }

    pub fn start(&mut self, query: Query, ticket: u64) -> bool {
        let job = match query {
            Query::Diagnostics => &mut self.check,
            Query::Signature => &mut self.call,
            _ => return false,
        };
        job.ticket == ticket && job.due.take().is_some()
    }

    pub fn hide_signature(&mut self) {
        self.signature = None;
        self.call = Pending::default();
    }

    pub fn receive(&mut self, ticket: u64, answer: Answer) {
        if ticket == self.call.ticket {
            self.signature = match answer {
                Answer::Signature(sig) => sig,
                _ => None,
            };
        } else if ticket == self.check.ticket && self.check.due.is_none() {
            self.check = Pending::default();
            match answer {
                Answer::Diagnostics(items) => self.diagnostics = items,
                Answer::Busy if self.retries < 3 => {
                    let delay = Duration::from_millis(750 << self.retries);
                    self.retries += 1;
                    self.check.schedule(Instant::now() + delay);
                }
                _ => {}
            }
        }
    }

    pub fn view(&self) -> Option<Element<'_, Action>> {
        let signature = self.signature.as_ref()?;
        let mut panel =
            column![super::code_text(&signature.label).wrapping(text::Wrapping::WordOrGlyph)]
                .spacing(4);
        if let Some(active) = &signature.active {
            panel = panel.push(text(format!("> {active}")).size(13).style(text::primary));
        }
        Some(
            container(panel)
                .padding(7)
                .max_width(510)
                .style(container::bordered_box)
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn busy_checks_retry_with_fresh_tickets_only_until_superseded_or_exhausted() {
        let mut hints = Hints::default();
        let busy = Answer::Busy;
        hints.changed(true, Instant::now());
        for _ in 0..4 {
            let ticket = hints.check.ticket;
            assert!(hints.start(Query::Diagnostics, ticket));
            hints.receive(ticket, busy.clone());
            assert!(!hints.start(Query::Diagnostics, ticket));
        }
        assert!(hints.check.due.is_none());
        hints.changed(true, Instant::now());
        let ticket = hints.check.ticket;
        assert!(hints.start(Query::Diagnostics, ticket));
        hints.receive(ticket, busy.clone());
        let retry = hints.check.ticket;
        assert!(hints.check.due.is_some());
        hints.changed(true, Instant::now());
        assert!(!hints.start(Query::Diagnostics, retry));
        let latest = hints.check.ticket;
        assert!(hints.start(Query::Diagnostics, latest));
        hints.receive(retry, busy);
        hints.receive(latest, Answer::Info("Luau LSP unavailable".into()));
        assert!(hints.check.due.is_none());
    }

    #[test]
    fn only_last_edit_is_checked_and_motion_does_not_postpone_it() {
        let mut hints = Hints::default();
        let now = Instant::now();
        hints.changed(true, now);
        let old = hints.check.ticket;
        hints.changed(true, now + Duration::from_millis(100));
        hints.changed(false, now + Duration::from_millis(200));
        assert_eq!(hints.check.due, Some(now + Duration::from_millis(600)));
        assert!(!hints.start(Query::Diagnostics, old));
        let latest = hints.check.ticket;
        assert!(hints.start(Query::Diagnostics, latest));
        assert!(!hints.start(Query::Diagnostics, latest));
        let at = numass_viewer_api::luau::Caret { line: 0, column: 0 };
        let result = Answer::Diagnostics(vec![Diagnostic {
            from: at,
            to: at,
            warning: false,
            message: "error".into(),
        }]);
        hints.receive(latest, result.clone());
        assert_eq!(hints.diagnostics.len(), 1);
        hints.changed(true, now);
        hints.receive(latest, result);
        assert!(hints.diagnostics.is_empty());
    }
}
