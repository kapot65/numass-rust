use super::super::{Message, Parameters, StepAction};
use super::assist::binding;
use super::*;
use iced::futures::StreamExt;
use iced_runtime::{Action as RuntimeAction, task::into_stream};
use numass_processing::preprocess::{PreprocessParams, PreprocessStep};

// Run with FONTCONFIG_FILE pointing to an empty font directory to mimic WASM.
#[tokio::test]
#[ignore = "Requires a wgpu adapter"]
async fn ascii_signature_renders_with_wgpu() {
    use iced::{Color, Font, Pixels, Renderer, Size, Theme, mouse};
    use iced_runtime::{UserInterface, core::renderer::Headless, user_interface::Cache};
    let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.), Some("wgpu"))
        .await
        .unwrap();
    let mut hints = hints::Hints::default();
    hints.signature = Some(numass_viewer_api::luau::Signature {
        label: "fir(channel: Channel, left: number)".into(),
        active: None,
    });
    let mut ui = UserInterface::build(
        hints.view().unwrap(),
        Size::new(400., 60.),
        Cache::default(),
        &mut renderer,
    );
    ui.draw(
        &mut renderer,
        &Theme::Dark,
        &Default::default(),
        mouse::Cursor::Unavailable,
    );
    let pixels = renderer.screenshot(Size::new(400, 60), 1., Color::BLACK);
    let ink = pixels
        .chunks_exact(4)
        .filter(|p| p[0] > 160 && p[1] > 160 && p[2] > 160)
        .count();
    assert!(ink > 50, "signature rendered only {ink} bright pixels");
}

#[tokio::test]
#[ignore = "Requires a wgpu adapter"]
async fn click_completion_at_caret_with_wgpu() {
    use iced::{Event, Font, Pixels, Point, Renderer, Size, mouse, window};
    use iced_runtime::{
        UserInterface,
        core::{clipboard, renderer::Headless},
        user_interface::Cache,
    };
    let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.), Some("wgpu"))
        .await
        .unwrap();
    let mut cache = Cache::default();
    let mut content = ScriptContent::new("host.");
    let mut send = |content: &ScriptContent, assist: &Assist, events: &[Event], point| {
        let editor = iced::widget::text_editor(content)
            .size(13)
            .height(160)
            .on_action(Action::Edit);
        let mut ui = UserInterface::build(
            assist.wrap(7, content, editor.into()),
            Size::new(400., 260.),
            std::mem::take(&mut cache),
            &mut renderer,
        );
        let mut messages = Vec::new();
        let _ = ui.update(
            events,
            mouse::Cursor::Available(point),
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        cache = ui.into_cache();
        messages
    };
    let click = [
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
    ];
    let mut assist = Assist::default();
    let on_host = Point::new(15., 10.);
    let moved = Event::Mouse(mouse::Event::CursorMoved { position: on_host });
    let redraw = |ms| {
        Event::Window(window::Event::RedrawRequested(
            iced::time::Instant::now() + std::time::Duration::from_millis(ms),
        ))
    };
    let before = content.cursor();
    assert!(send(&content, &assist, &[moved, redraw(100)], on_host).is_empty());
    let hovered = send(&content, &assist, &[redraw(900)], on_host);
    assert!(
        matches!(hovered.as_slice(), [Action::HoverAt(at, _)] if at.line == 0 && at.column < 4),
        "{hovered:?}"
    );
    assert_eq!(content.cursor(), before);
    assert!(send(&content, &assist, &[redraw(1200)], on_host).is_empty());
    let point = Point::new(120., 10.);
    let leave = send(
        &content,
        &assist,
        &[
            Event::Mouse(mouse::Event::CursorMoved { position: point }),
            redraw(1800),
        ],
        point,
    );
    assert!(matches!(leave.as_slice(), [Action::Leave]));
    assist
        .hints
        .diagnostics
        .push(numass_viewer_api::luau::Diagnostic {
            from: Caret { line: 0, column: 0 },
            to: Caret { line: 0, column: 4 },
            warning: false,
            message: "Unknown symbol".into(),
        });
    let moved = Event::Mouse(mouse::Event::CursorMoved { position: on_host });
    let explanation = send(&content, &assist, &[moved, redraw(900)], on_host);
    assert!(matches!(explanation.as_slice(), [Action::Explain(0, _)]));
    let modifiers = |m| Event::Keyboard(iced::keyboard::Event::ModifiersChanged(m));
    let events = [
        modifiers(iced::keyboard::Modifiers::CTRL),
        click[0].clone(),
        click[1].clone(),
        modifiers(iced::keyboard::Modifiers::empty()),
    ];
    let jump = send(&content, &assist, &events, on_host);
    assert!(
        matches!(jump.as_slice(), [Action::Leave, Action::DefinitionAt(at)] if at.line == 0 && at.column < 4),
        "{jump:?}"
    );
    assist.hints.diagnostics.clear();
    for msg in send(&content, &assist, &click, point) {
        if let Action::Edit(action) = msg {
            content.perform(action);
        }
    }
    let at = Caret { line: 0, column: 5 };
    assist.ticket = 1;
    assist.completion = Some(Completion::default());
    assist.answer = Some(Answer::Completions(vec![
        numass_viewer_api::luau::Suggestion {
            label: "fir".into(),
            detail: "(channel: Channel) -> ()".into(),
            documentation: "Фильтр".into(),
            insert: "fir".into(),
            from: at,
            to: at,
        },
    ]));
    let _ = send(
        &content,
        &assist,
        &[Event::Window(window::Event::RedrawRequested(
            iced::time::Instant::now(),
        ))],
        point,
    );
    let messages = send(&content, &assist, &click, Point::new(80., 35.));
    assert!(
        matches!(messages.as_slice(), [Action::Choose(1, 0)]),
        "{messages:?}"
    );
}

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
fn expanded_panel_keeps_the_selected_document_and_pending_lsp_request() {
    let mut draft = draft();
    let id = draft.steps[1].id;
    let _ = draft.update(Message::Step(id, StepAction::Toggle));
    let _ = draft.update_luau(id, Action::Edit(text_editor::Action::SelectAll));
    let _ = draft.update_luau(id, Action::Request(Query::Definition));
    let editor = draft.steps[1].script.as_ref().unwrap();
    let cursor = editor.content.cursor();
    let ticket = editor.assist.ticket;
    assert!(cursor.selection.is_some());
    let normal = draft.panel().as_widget().tag();
    let fill = iced::Size::new(iced::Fill, iced::Fill);
    assert_eq!(draft.panel().as_widget().size(), fill);

    let _ = draft.update(Message::Luau(id, Action::Expand));
    assert!(draft.panel().as_widget().tag() != normal);
    assert_eq!(draft.panel().as_widget().size(), fill);
    let _ = draft.update_luau(id, Action::Received(ticket, Answer::Info("ready".into())));
    let _ = draft.update(Message::Luau(id, Action::Collapse));
    assert!(draft.panel().as_widget().tag() == normal);
    let editor = draft.steps[1].script.as_ref().unwrap();
    assert_eq!(editor.content.cursor(), cursor);
    assert!(matches!(&editor.assist.answer, Some(Answer::Info(s)) if s == "ready"));
}

#[tokio::test]
#[ignore = "Requires a wgpu adapter"]
async fn expanded_editor_receives_clicks_beyond_inline_height_with_wgpu() {
    use iced::{Event, Font, Pixels, Point, Renderer, Size, mouse};
    use iced_runtime::{
        UserInterface,
        core::{clipboard, renderer::Headless},
        user_interface::Cache,
    };
    let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.), Some("wgpu"))
        .await
        .unwrap();
    let mut draft = draft();
    let id = draft.steps[1].id;
    let _ = draft.update(Message::Luau(id, Action::Expand));
    let mut ui = UserInterface::build(
        draft.panel(),
        Size::new(400., 600.),
        Cache::default(),
        &mut renderer,
    );
    let mut messages = Vec::new();
    let _ = ui.update(
        &[Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Left,
        ))],
        mouse::Cursor::Available(Point::new(120., 440.)),
        &mut renderer,
        &mut clipboard::Null,
        &mut messages,
    );
    assert!(
        messages.iter().any(|msg| matches!(msg,
            Message::Luau(row, Action::Edit(text_editor::Action::Click(_))) if *row == id
        )),
        "{messages:?}"
    );
}

#[test]
fn dot_requests_once_and_late_completion_replaces_typed_prefix() {
    use text_editor::{Action as A, Edit};
    let mut draft = draft();
    let id = draft.steps[0].id;
    let step = |action| Message::Luau(id, Action::Edit(action));
    let insert = |c| step(A::Edit(Edit::Insert(c)));
    let _ = draft.update(step(A::SelectAll));
    let _ = draft.update(step(A::Edit(Edit::Paste("return host".to_string().into()))));
    let pending = draft.update(insert('.'));
    let ticket = draft.steps[0].script.as_ref().unwrap().assist.ticket;
    assert_ne!(ticket, 0);
    assert!(into_stream(draft.update(insert('f'))).is_none());
    let at = Caret {
        line: 0,
        column: 12,
    };
    let items = std::iter::repeat_n("log", 15)
        .chain(["fir"])
        .map(|s| numass_viewer_api::luau::Suggestion {
            label: s.into(),
            detail: String::new(),
            documentation: String::new(),
            insert: s.into(),
            from: at,
            to: at,
        })
        .collect();
    let _ = draft.update_luau(id, Action::Received(ticket, Answer::Completions(items)));
    use iced::keyboard::{
        Key, Modifiers,
        key::{Code, Named, Physical},
    };
    let press = |draft: &mut Parameters, named| {
        let key = Key::Named(named);
        let event = text_editor::KeyPress {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(Code::Enter),
            modifiers: Modifiers::empty(),
            text: None,
            status: text_editor::Status::Focused { is_hovered: false },
        };
        let assist = &draft.steps[0].script.as_ref().unwrap().assist;
        let Some(text_editor::Binding::Custom(message)) = assist.binding(event) else {
            panic!("unhandled {named:?}")
        };
        let _ = draft.update(Message::Luau(id, message));
    };
    let _ = draft.update(step(A::Edit(Edit::Backspace)));
    press(&mut draft, Named::ArrowDown);
    assert_eq!(
        draft.steps[0]
            .script
            .as_ref()
            .unwrap()
            .assist
            .completion
            .as_ref()
            .unwrap()
            .selected,
        1
    );
    press(&mut draft, Named::ArrowUp);
    let _ = draft.update(insert('f'));
    let _ = draft.update(insert('i'));
    draft.json_error = Some("previous export failed".into());
    let _ = draft.update(Message::Luau(id, Action::Choose(ticket + 1, 15)));
    assert!(draft.json_error.is_some());
    press(&mut draft, Named::Enter);
    assert!(draft.json_error.is_none());
    assert_eq!(
        draft.steps[0].script.as_ref().unwrap().content.text(),
        "return host.fir"
    );
    drop(pending);
}

#[test]
fn no_automatic_request_in_literals_comments_or_numbers() {
    use text_editor::{Action as A, Edit};
    for text in [
        "-- host",
        "--[[\nhost",
        "return 'host",
        "return 3",
        "return a.",
    ] {
        let mut draft = draft();
        let id = draft.steps[0].id;
        let mut edit = |action| draft.update(Message::Luau(id, Action::Edit(action)));
        let _ = edit(A::SelectAll);
        let _ = edit(A::Edit(Edit::Paste(text.to_owned().into())));
        assert!(
            into_stream(edit(A::Edit(Edit::Insert('.')))).is_none(),
            "{text}"
        );
    }
}

#[test]
fn tab_indents_and_shift_tab_restores_selected_lines() {
    use iced::keyboard::{
        Key, Modifiers,
        key::{Code, Named, Physical},
    };
    let mut source = String::from("local a = 1\nreturn a");
    let mut editor = Editor::new(&source);
    editor.edit(&mut source, text_editor::Action::SelectAll);
    for (modifiers, expected) in [
        (Modifiers::empty(), "    local a = 1\n    return a"),
        (Modifiers::SHIFT, "local a = 1\nreturn a"),
    ] {
        let event = text_editor::KeyPress {
            key: Key::Named(Named::Tab),
            modified_key: Key::Named(Named::Tab),
            physical_key: Physical::Code(Code::Tab),
            modifiers,
            text: None,
            status: text_editor::Status::Focused { is_hovered: false },
        };
        let Some(text_editor::Binding::Custom(Action::Edit(action))) =
            Assist::default().binding(event)
        else {
            panic!("missing Tab binding")
        };
        editor.edit(&mut source, action);
        assert_eq!(source, expected);
    }
}

#[test]
fn hover_is_independent_of_diagnostics_and_ignores_late_results() {
    let mut draft = draft();
    let id = draft.steps[0].id;
    let get = |draft: &Parameters| {
        draft.steps[0]
            .script
            .as_ref()
            .unwrap()
            .assist
            .hover
            .as_ref()
            .map(|tip| tip.ticket)
    };
    let at = Caret { line: 0, column: 0 };
    draft.steps[0]
        .script
        .as_mut()
        .unwrap()
        .assist
        .hints
        .diagnostics
        .push(numass_viewer_api::luau::Diagnostic {
            from: at,
            to: at,
            message: "error".into(),
            warning: false,
        });
    let hover = Action::HoverAt(
        text_editor::Position { line: 0, column: 7 },
        iced::Point::new(60., 10.),
    );
    let _ = draft.update_luau(id, hover.clone());
    let old = get(&draft).unwrap();
    let _ = draft.update_luau(id, Action::Leave);
    let _ = draft.update_luau(id, hover);
    let new = get(&draft).unwrap();
    let _ = draft.update_luau(
        id,
        Action::Received(
            new,
            Answer::Info("```luau\nhost: Host\n```\nОписание".into()),
        ),
    );
    let _ = draft.update_luau(id, Action::Received(old, Answer::Info("stale".into())));
    let assist = &draft.steps[0].script.as_ref().unwrap().assist;
    assert_eq!(assist.hints.diagnostics[0].message, "error");
    assert_eq!(
        assist.hover.as_ref().unwrap().text.as_deref(),
        Some("host: Host\nОписание")
    );
    let _ = draft.update_luau(id, Action::Leave);
    let _ = draft.update_luau(id, Action::Received(new, Answer::Info("late".into())));
    assert_eq!(get(&draft), None);
}

#[test]
fn definition_jumps_directly_without_a_second_click() {
    let mut draft = draft();
    let id = draft.steps[0].id;
    let _ = draft.update_luau(id, Action::Request(Query::Definition));
    let ticket = draft.steps[0].script.as_ref().unwrap().assist.ticket;
    let at = Caret { line: 0, column: 7 };
    let _ = draft.update_luau(
        id,
        Action::Received(
            ticket,
            Answer::Locations(vec![(at, "Go to definition".into())]),
        ),
    );
    assert_eq!(
        draft.steps[0]
            .script
            .as_ref()
            .unwrap()
            .content
            .cursor()
            .position,
        position(at)
    );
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
    assert!(binding(press.clone()).is_none());
    press.status = text_editor::Status::Focused { is_hovered: false };
    assert!(matches!(
        binding(press),
        Some(text_editor::Binding::Custom(Action::Request(
            Query::Complete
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
    assert!(matches!(into_stream(large).unwrap().next().await,
        Some(RuntimeAction::Output(Action::Received(1, Answer::Info(info)))) if info.contains("256 KiB")));
    assert!(matches!(
        into_stream(busy).unwrap().next().await,
        Some(RuntimeAction::Output(Action::Received(4, Answer::Busy)))
    ));
}

#[test]
fn reset_keeps_unchanged_documents_but_rejects_pre_reset_replies() {
    let mut draft = draft();
    let id = draft.steps[0].id;
    let _ = draft.update_luau(id, Action::Edit(text_editor::Action::SelectAll));
    let _ = draft.update_luau(id, Action::Request(Query::Definition));
    let editor = draft.steps[0].script.as_ref().unwrap();
    let ticket = editor.assist.ticket;
    let cursor = editor.content.cursor();
    assert!(cursor.selection.is_some());
    let mut applied = draft.fields().unwrap();
    applied.histogram.bins += 1;
    applied.preprocess.steps[1] = PreprocessStep::Script {
        source: "return 42".into(),
    };
    let next = draft.next_id;
    let _ = draft.update(Message::OpenJson);
    let _ = draft.update(Message::Json(text_editor::Action::Edit(
        text_editor::Edit::Insert('!'),
    )));
    let _ = draft.update(Message::UseJson);
    assert!(draft.json_error.is_some());

    draft.reset(applied.clone());
    assert!(draft.json.is_none() && draft.json_error.is_none());
    assert_eq!(draft.fields().unwrap(), applied);
    assert!(draft.steps.iter().all(|row| row.id >= next));
    let _ = draft.update_luau(id, Action::Received(ticket, Answer::Info("late".into())));
    let editor = draft.steps[0].script.as_ref().unwrap();
    assert!(editor.assist.answer.is_none());
    assert_eq!(editor.content.cursor(), cursor);
    assert_eq!(
        draft.steps[1].script.as_ref().unwrap().content.text(),
        "return 42"
    );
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
    let _ = draft.update(Message::Luau(
        id,
        Action::Edit(text_editor::Action::Edit(text_editor::Edit::Insert('x'))),
    ));
    let _ = draft.update_luau(id, reply(new, "stale"));
    assert_eq!(info(&draft, 1), None);
}

#[tokio::test]
#[ignore = "requires luau-lsp 1.71.0"]
async fn live_automatic_hints_follow_nested_calls_and_clear_after_fix() {
    use text_editor::{Action as A, Edit};
    async fn flush(draft: &mut Parameters) {
        let mut messages = vec![];
        let row = &draft.steps[0];
        let id = row.id;
        row.script.as_ref().unwrap().assist.hints.poll(
            iced::time::Instant::now() + std::time::Duration::from_secs(1),
            &mut iced::advanced::Shell::new(&mut messages),
        );
        for message in messages {
            if let Some(mut stream) = into_stream(draft.update(Message::Luau(id, message)))
                && let Some(RuntimeAction::Output(reply)) = stream.next().await
            {
                let _ = draft.update(reply);
            }
        }
    }
    let mut draft = draft();
    let id = draft.steps[0].id;
    let step = |a| Message::Luau(id, Action::Edit(a));
    let _ = draft.update(step(A::SelectAll));
    let prefix = "local function scale(value: number, gain: number) return value * gain end\nreturn scale(scale(1, 2), ";
    let _ = draft.update(step(A::Edit(Edit::Paste(prefix.to_owned().into()))));
    flush(&mut draft).await;
    let hints = &draft.steps[0].script.as_ref().unwrap().assist.hints;
    assert_eq!(
        hints.signature.as_ref().and_then(|s| s.active.as_deref()),
        Some("gain: number")
    );
    assert!(!hints.diagnostics.is_empty());
    let _ = draft.update(step(A::Edit(Edit::Paste("3)".to_owned().into()))));
    flush(&mut draft).await;
    let hints = &draft.steps[0].script.as_ref().unwrap().assist.hints;
    assert!(hints.signature.is_none());
    assert!(hints.diagnostics.is_empty(), "{:?}", hints.diagnostics);
}

#[tokio::test]
#[ignore = "requires NUMASS_LUAU_LSP pointing to luau-lsp 1.71.0"]
async fn live_iced_completion_updates_only_the_queried_draft() {
    let mut draft = draft();
    let id = draft.steps[0].id;
    let _ = draft.update(Message::Luau(
        id,
        Action::Edit(text_editor::Action::Move(text_editor::Motion::End)),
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
