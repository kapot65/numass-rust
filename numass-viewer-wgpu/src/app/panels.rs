use iced::widget::pane_grid::{
    Axis,
    Configuration::{Pane, Split},
    ResizeEvent, State,
};

pub(super) enum Panel {
    Catalog,
    Chart,
    Parameters,
}

pub(super) fn initial() -> State<Panel> {
    State::with_configuration(Split {
        axis: Axis::Vertical,
        ratio: 0.26,
        a: Box::new(Pane(Panel::Catalog)),
        b: Box::new(Split {
            axis: Axis::Vertical,
            ratio: 0.64,
            a: Box::new(Pane(Panel::Chart)),
            b: Box::new(Pane(Panel::Parameters)),
        }),
    })
}

pub(super) fn resize(panes: &mut State<Panel>, event: ResizeEvent) {
    use iced::widget::pane_grid::Node;
    let Node::Split { id, ratio, b, .. } = panes.layout() else {
        return;
    };
    let Node::Split {
        id: inner,
        ratio: chart,
        ..
    } = b.as_ref()
    else {
        return;
    };
    // The second split is relative to the chart + parameters region. Keep its
    // right edge anchored when dragging the catalog divider.
    let (outer, inner, left) = (*id, *inner, *ratio);
    let right = (1.0 - left) * (1.0 - chart);
    const SIDE: f32 = 0.15;
    const CENTER: f32 = 0.22;
    let limit = |other: f32| (1.0 - other - CENTER).max(SIDE);
    let (left, right) = if event.split == outer {
        (event.ratio.clamp(SIDE, limit(right)), right)
    } else {
        (
            left,
            ((1.0 - left) * (1.0 - event.ratio)).clamp(SIDE, limit(left)),
        )
    };
    panes.resize(outer, left);
    panes.resize(inner, 1.0 - right / (1.0 - left));
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::widget::pane_grid::Node;

    #[test]
    fn dragging_each_divider_leaves_the_opposite_panel_in_place() {
        let mut panes = initial();
        let Node::Split { id: left, b, .. } = panes.layout() else {
            panic!()
        };
        let Node::Split { id: right, .. } = b.as_ref() else {
            panic!()
        };
        let (left, right) = (*left, *right);
        let widths = |panes: &State<Panel>| {
            let regions = panes
                .layout()
                .pane_regions(10., 160., iced::Size::new(1256., 700.));
            let mut sides = [0.; 2];
            for (pane, panel) in panes.iter() {
                match panel {
                    Panel::Catalog => sides[0] = regions[pane].width,
                    Panel::Parameters => sides[1] = regions[pane].width,
                    Panel::Chart => assert!(regions[pane].width >= 160.),
                }
            }
            sides
        };
        let original = widths(&panes);
        resize(
            &mut panes,
            ResizeEvent {
                split: left,
                ratio: 0.4,
            },
        );
        let wider = widths(&panes);
        assert!(wider[0] > original[0]);
        assert!(
            (wider[1] - original[1]).abs() <= 1.,
            "{original:?} -> {wider:?}"
        );
        resize(
            &mut panes,
            ResizeEvent {
                split: right,
                ratio: 0.45,
            },
        );
        let both = widths(&panes);
        assert!(both[1] > wider[1]);
        assert_eq!(both[0], wider[0]);
    }
}
