use super::super::StepAction;
use super::*;
use iced::futures::StreamExt;
use iced_runtime::{Action as RuntimeAction, task::into_stream};
use numass_processing::preprocess::{PreprocessParams, PreprocessStep};

fn draft() -> Parameters {
    let mut draft = Parameters::default();
    let _ = draft.update(Message::Preprocess(PreprocessParams::empty()));
    for _ in 0..2 {
        let _ = draft.update(Message::AddStep(PreprocessStep::Script {
            source: "return host.fi".into(),
        }));
    }
    draft
}

#[test]
fn only_the_focused_script_handles_ctrl_space() {
    use iced::keyboard::{
        Key, Modifiers,
        key::{Code, Named, Physical},
    };
    let key = Key::Named(Named::Space);
    let mut press = text_editor::KeyPress {
        key: key.clone(),
        modified_key: key,
        physical_key: Physical::Code(Code::Space),
        modifiers: Modifiers::CTRL,
        text: None,
        status: text_editor::Status::Active,
    };
    assert!(binding(7, press.clone()).is_none());
    press.status = text_editor::Status::Focused { is_hovered: false };
    assert!(matches!(
        binding(7, press),
        Some(text_editor::Binding::Custom(Message::Luau(
            7,
            Action::Request(Query::Complete)
        )))
    ));
}

#[tokio::test]
async fn bounded_queue_and_oversized_scripts_do_not_block_input() {
    let mut client = Client::default();
    let at = text_editor::Position { line: 0, column: 0 };
    let large = client.request(0, 1, Query::Diagnostics, &"x".repeat(256 * 1024 + 1), at);
    let _first = client.request(0, 2, Query::Diagnostics, "", at);
    let _second = client.request(0, 3, Query::Diagnostics, "", at);
    let busy = client.request(0, 4, Query::Diagnostics, "", at);
    for (task, reason) in [(large, "256 KiB"), (busy, "busy")] {
        let mut stream = into_stream(task).unwrap();
        let Some(RuntimeAction::Output(Message::Luau(_, Action::Received(_, Answer::Info(info))))) =
            stream.next().await
        else {
            panic!("expected refusal")
        };
        assert!(info.contains(reason), "{info}");
    }
}

#[test]
fn stale_replies_cannot_replace_newer_results_or_cross_rows() {
    let mut draft = draft();
    let id = draft.steps[0].id;
    let current =
        |draft: &Parameters, i: usize| draft.steps[i].script.as_ref().unwrap().assist.ticket;
    let _ = draft.update_luau(id, Action::Request(Query::Hover));
    let old = current(&draft, 0);
    let _ = draft.update_luau(id, Action::Request(Query::Hover));
    let new = current(&draft, 0);
    let _ = draft.update(Message::Step(id, StepAction::Down));
    let reply = |ticket, s: &str| Action::Received(ticket, Answer::Info(s.into()));
    let _ = draft.update_luau(id, reply(new, "new"));
    let _ = draft.update_luau(id, reply(old, "old"));
    let info =
        |draft: &Parameters, i: usize| match &draft.steps[i].script.as_ref().unwrap().assist.answer
        {
            Some(Answer::Info(s)) => Some(s.clone()),
            _ => None,
        };
    assert_eq!(info(&draft, 0), None);
    assert_eq!(info(&draft, 1).as_deref(), Some("new"));
    let _ = draft.update(Message::Step(
        id,
        StepAction::Script(text_editor::Action::Edit(text_editor::Edit::Insert('x'))),
    ));
    let _ = draft.update_luau(id, reply(new, "stale"));
    assert_eq!(info(&draft, 1), None);
}

#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0"]
async fn live_iced_completion_updates_only_the_queried_draft() {
    let mut draft = draft();
    let id = draft.steps[0].id;
    let _ = draft.update(Message::Step(
        id,
        StepAction::Script(text_editor::Action::Move(text_editor::Motion::End)),
    ));
    let task = draft.update(Message::Luau(id, Action::Request(Query::Complete)));
    let mut stream = into_stream(task).expect("LSP task");
    let Some(RuntimeAction::Output(Message::Luau(row, action))) = stream.next().await else {
        panic!("no reply")
    };
    assert_eq!(row, id);
    let _ = draft.update(Message::Luau(id, action));
    let assist = &draft.steps[0].script.as_ref().unwrap().assist;
    let Some(Answer::Completions(items)) = &assist.answer else {
        panic!("{:?}", assist.answer)
    };
    let index = items.iter().position(|item| item.label == "fir").unwrap();
    let _ = draft.update(Message::Luau(id, Action::Choose(assist.ticket, index)));
    assert_eq!(
        draft.steps[0].step,
        PreprocessStep::Script {
            source: "return host.fir".into()
        }
    );
    assert_eq!(
        draft.steps[1].step,
        PreprocessStep::Script {
            source: "return host.fi".into()
        }
    );
}
