use iced::alignment::{Horizontal, Vertical};
#[cfg(not(feature = "canvas"))]
use iced::widget::text::Wrapping;
use iced::widget::{column, container, row, text};
use iced::{Color, Element, Length};

/// Stack the element with the labels on the bottom and left.
pub(crate) fn stack_with_labels<'a, M: 'a>(
    widget: impl Into<Element<'a, M>>,
    x_label: &'a str,
    y_label: &'a str,
    axis_label_size: f32,
    axis_label_color: Color,
) -> Element<'a, M> {
    if x_label.is_empty() && y_label.is_empty() {
        widget.into()
    } else if x_label.is_empty() {
        row![
            y_axis_label(y_label, axis_label_size, axis_label_color),
            widget.into()
        ]
        .into()
    } else if y_label.is_empty() {
        column![
            widget.into(),
            x_axis_label(x_label, axis_label_size, axis_label_color)
        ]
        .into()
    } else {
        row![
            y_axis_label(y_label, axis_label_size, axis_label_color),
            column![
                widget.into(),
                x_axis_label(x_label, axis_label_size, axis_label_color)
            ]
        ]
        .into()
    }
}

fn x_axis_label<'a, M: 'a>(label: &'a str, size: f32, color: Color) -> Element<'a, M> {
    container(text(label).size(size).color(color))
        .align_x(Horizontal::Center)
        .align_y(Vertical::Bottom)
        .width(Length::Fill)
        .height(Length::Shrink)
        .into()
}

#[cfg(feature = "canvas")]
fn y_axis_label<'a, M: 'a>(label: &'a str, size: f32, color: Color) -> Element<'a, M> {
    use iced::advanced::text::Renderer as _;
    use iced::widget::canvas;
    use iced::{Rectangle, Renderer, Theme, Vector, mouse};

    struct Title<'a> {
        label: &'a str,
        size: f32,
        color: Color,
    }

    impl<M> canvas::Program<M> for Title<'_> {
        type State = ();

        fn draw(
            &self,
            _: &(),
            renderer: &Renderer,
            _: &Theme,
            bounds: Rectangle,
            _: mouse::Cursor,
        ) -> Vec<canvas::Geometry> {
            let mut frame = canvas::Frame::new(renderer, bounds.size());
            frame.translate(Vector::new(bounds.width / 2.0, bounds.height / 2.0));
            frame.rotate(-std::f32::consts::FRAC_PI_2);
            frame.fill_text(canvas::Text {
                content: self.label.to_owned(),
                // WASM uses the renderer's bundled Fira Sans, not a system font.
                font: renderer.default_font(),
                size: self.size.into(),
                color: self.color,
                align_x: Horizontal::Center.into(),
                align_y: Vertical::Center,
                ..Default::default()
            });
            vec![frame.into_geometry()]
        }
    }

    canvas(Title { label, size, color })
        .width(size * 1.4)
        .height(Length::Fill)
        .into()
}

#[cfg(not(feature = "canvas"))]
fn y_axis_label<'a, M: 'a>(label: &'a str, size: f32, color: Color) -> Element<'a, M> {
    container(text(label).size(size).color(color).wrapping(Wrapping::Word))
        .align_x(Horizontal::Left)
        .align_y(Vertical::Center)
        .width(Length::Shrink)
        .max_width(100.0)
        .height(Length::Fill)
        .into()
}
