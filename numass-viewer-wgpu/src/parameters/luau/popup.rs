use super::{Action, ScriptContent, hover};
use iced::advanced::{
    Clipboard, InputMethod, Layout, Overlay, Shell, Widget, layout, mouse, overlay, renderer,
    widget::{Operation, Tree, tree},
};
use iced::{Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector, window};

pub(super) fn wrap<'a>(
    id: usize,
    content: &'a ScriptContent,
    editor: Element<'a, Action>,
    menu: Option<Element<'a, Action>>,
    dismiss: Option<Action>,
    assist: &'a super::Assist,
) -> Element<'a, Action> {
    let tip = assist.hover.as_ref().filter(|tip| tip.text.is_some());
    Element::new(Popup {
        id,
        hints: &assist.hints,
        content,
        pointer: tip.map(|t| t.point),
        editor,
        menu: tip.and_then(hover::Tip::view).or(menu),
        dismiss,
    })
}

struct Popup<'a> {
    id: usize,
    hints: &'a super::hints::Hints,
    content: &'a ScriptContent,
    pointer: Option<Point>,
    editor: Element<'a, Action>,
    menu: Option<Element<'a, Action>>,
    dismiss: Option<Action>,
}

#[derive(Default)]
struct State {
    hover: hover::Tracker,
    control: bool,
    caret: Option<Rectangle>,
}

impl Widget<Action, Theme, Renderer> for Popup<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        std::iter::once(&self.editor)
            .chain(&self.menu)
            .map(Tree::new)
            .collect()
    }

    fn diff(&self, tree: &mut Tree) {
        if let Some(menu) = &self.menu {
            tree.diff_children(&[&self.editor, menu]);
        } else {
            tree.diff_children(&[&self.editor]);
        }
    }

    fn size(&self) -> Size<Length> {
        self.editor.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let node = self
            .editor
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits);
        self.content.layout(node.size());
        node
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.editor
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Action>,
        viewport: &Rectangle,
    ) {
        let point = if self.dismiss.is_none() && cursor.is_over(*viewport) {
            cursor.position_in(layout.bounds())
        } else {
            None
        };
        let state = tree.state.downcast_mut::<State>();
        match event {
            Event::Keyboard(iced::keyboard::Event::ModifiersChanged(modifiers)) => {
                state.control = modifiers.control()
            }
            Event::Window(window::Event::Unfocused) => state.control = false,
            Event::Window(window::Event::RedrawRequested(now)) => self.hints.poll(*now, shell),
            _ => {}
        }
        state.hover.update(
            self.id,
            self.content,
            &self.hints.diagnostics,
            event,
            point,
            shell,
        );
        if state.control
            && matches!(
                event,
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            )
            && let Some(at) = point.and_then(|p| self.content.symbol(p))
        {
            shell.publish(Action::DefinitionAt(at));
            shell.capture_event();
            return;
        }
        // The shell is shared: an earlier editor may already own the IME.
        let had_ime = shell.input_method().is_enabled();
        self.editor.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );

        if matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            let caret = match shell.input_method() {
                InputMethod::Enabled { cursor, .. } if !had_ime => {
                    Some(*cursor - (layout.position() - Point::ORIGIN))
                }
                _ => None,
            };
            let state = tree.state.downcast_mut::<State>();
            if state.caret != caret {
                state.caret = caret;
                // Iced laid out overlays before updating the editor.
                if self.menu.is_some() {
                    shell.invalidate_layout();
                }
            }
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.editor.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
        self.content
            .draw_diagnostics(renderer, layout.bounds(), viewport, &self.hints.diagnostics);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.editor.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Action, Theme, Renderer>> {
        if self.menu.is_none() && self.dismiss.is_none() {
            return self.editor.as_widget_mut().overlay(
                &mut tree.children[0],
                layout,
                renderer,
                viewport,
                translation,
            );
        }

        let caret = self
            .pointer
            .map(|p| Rectangle::new(p, Size::new(1., 18.)))
            .or(tree.state.downcast_ref::<State>().caret)
            .and_then(|rect| anchor(rect, layout.bounds(), translation, viewport));
        let menu = self
            .menu
            .as_mut()
            .zip(caret)
            .map(|(element, caret)| Visible {
                element,
                tree: &mut tree.children[1],
                caret,
            });
        Some(overlay::Element::new(Box::new(Menu {
            menu,
            dismiss: self.dismiss.as_ref(),
        })))
    }
}

fn anchor(
    relative: Rectangle,
    editor: Rectangle,
    translation: Vector,
    viewport: &Rectangle,
) -> Option<Rectangle> {
    let editor = editor + translation;
    let caret = relative + (editor.position() - Point::ORIGIN);
    editor
        .intersection(viewport)?
        .intersects(&caret)
        .then_some(caret)
}

fn place(caret: Rectangle, menu: Size, window: Size) -> Point {
    let below = caret.y + caret.height;
    let y = if below + menu.height <= window.height {
        below
    } else {
        caret.y - menu.height
    };
    Point::new(
        caret.x.clamp(0.0, (window.width - menu.width).max(0.0)),
        y.clamp(0.0, (window.height - menu.height).max(0.0)),
    )
}

struct Menu<'b, 'a> {
    menu: Option<Visible<'b, 'a>>,
    dismiss: Option<&'b Action>,
}

struct Visible<'b, 'a> {
    element: &'b mut Element<'a, Action>,
    tree: &'b mut Tree,
    caret: Rectangle,
}

impl Overlay<Action, Theme, Renderer> for Menu<'_, '_> {
    fn layout(&mut self, renderer: &Renderer, window: Size) -> layout::Node {
        let Some(menu) = &mut self.menu else {
            // Still listen for dismissal when the caret is clipped.
            return layout::Node::new(Size::ZERO);
        };
        let limits = layout::Limits::new(Size::ZERO, window);
        let node = menu
            .element
            .as_widget_mut()
            .layout(menu.tree, renderer, &limits);
        let position = place(menu.caret, node.size(), window);
        node.move_to(position)
    }

    fn update(
        &mut self,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Action>,
    ) {
        let press = matches!(event, Event::Mouse(mouse::Event::ButtonPressed(_)));
        let inside = cursor.is_over(layout.bounds());
        if (press && !inside) || matches!(event, Event::Window(window::Event::Unfocused)) {
            if let Some(message) = self.dismiss {
                shell.publish(message.clone());
            }
            return;
        }
        if let Some(menu) = &mut self.menu {
            menu.element.as_widget_mut().update(
                menu.tree,
                event,
                layout,
                cursor,
                renderer,
                clipboard,
                shell,
                &layout.bounds(),
            );
            if press && inside {
                shell.capture_event();
            }
        }
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        if let Some(menu) = &self.menu {
            menu.element.as_widget().draw(
                menu.tree,
                renderer,
                theme,
                style,
                layout,
                cursor,
                &layout.bounds(),
            );
        }
    }

    fn mouse_interaction(
        &self,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        if let Some(menu) = &self.menu {
            menu.element.as_widget().mouse_interaction(
                menu.tree,
                layout,
                cursor,
                &layout.bounds(),
                renderer,
            )
        } else {
            mouse::Interaction::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_below_or_flips_and_clamps_to_window() {
        let window = Size::new(320.0, 240.0);
        let menu = Size::new(190.0, 144.0);
        let caret = |x, y| Rectangle::new(Point::new(x, y), Size::new(1.0, 20.0));

        assert_eq!(
            place(caret(30.0, 40.0), menu, window),
            Point::new(30.0, 60.0)
        );
        assert_eq!(
            place(caret(300.0, 200.0), menu, window),
            Point::new(130.0, 56.0)
        );
        assert_eq!(
            place(caret(10.0, 40.0), menu, Size::new(100.0, 90.0)),
            Point::ORIGIN
        );
    }

    #[test]
    fn translates_caret_with_editor_and_hides_it_outside_visible_area() {
        let editor = Rectangle::new(Point::new(20.0, 100.0), Size::new(220.0, 80.0));
        let viewport = Rectangle::with_size(Size::new(300.0, 100.0));
        let caret = Rectangle::new(Point::new(10.0, 30.0), Size::new(1.0, 20.0));
        let visible = |dy| anchor(caret, editor, Vector::new(0.0, dy), &viewport);

        assert_eq!(visible(-60.0).unwrap().position(), Point::new(30.0, 70.0));
        assert_eq!(visible(0.0), None);
        assert_eq!(visible(-150.0), None);
    }
}
