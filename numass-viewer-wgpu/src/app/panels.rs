use iced::widget::pane_grid::{
    Axis,
    Configuration::{Pane, Split},
    Node, ResizeEvent, State,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Panel {
    Catalog,
    Chart,
    Parameters,
}

pub(super) struct Panels {
    pub grid: State<Panel>,
    // Fractions of the whole window, retained even while a pane is closed.
    left: f32,
    right: f32,
}

impl Default for Panels {
    fn default() -> Self {
        Self::new(0.26, 0.74 * 0.36, true, true)
    }
}

impl Panels {
    fn new(left: f32, right: f32, files: bool, settings: bool) -> Self {
        // Allocate the same pane IDs in all layouts so Iced retains the chart state.
        let mut grid = State::with_configuration(Split {
            axis: Axis::Vertical,
            ratio: left,
            a: Box::new(Pane(Panel::Catalog)),
            b: Box::new(Split {
                axis: Axis::Vertical,
                ratio: 1.0 - right / if files { 1.0 - left } else { 1.0 },
                a: Box::new(Pane(Panel::Chart)),
                b: Box::new(Pane(Panel::Parameters)),
            }),
        });
        for (panel, open) in [(Panel::Catalog, files), (Panel::Parameters, settings)] {
            if !open {
                let id = grid.iter().find(|(_, p)| **p == panel).unwrap().0;
                grid.close(*id);
            }
        }
        Self { grid, left, right }
    }

    pub fn open(&self, panel: Panel) -> bool {
        self.grid.iter().any(|(_, p)| *p == panel)
    }

    pub fn toggle(&mut self, panel: Panel) {
        let files = self.open(Panel::Catalog) != (panel == Panel::Catalog);
        let settings = self.open(Panel::Parameters) != (panel == Panel::Parameters);
        *self = Self::new(self.left, self.right, files, settings);
    }

    pub fn resize(&mut self, event: ResizeEvent) {
        let Node::Split { id, b, .. } = self.grid.layout() else {
            return;
        };
        let files = self.open(Panel::Catalog);
        let settings = self.open(Panel::Parameters);
        let outer = *id;
        let inner = match b.as_ref() {
            Node::Split { id, .. } => Some(*id),
            _ => None,
        };
        const SIDE: f32 = 0.15;
        const CENTER: f32 = 0.22;
        let limit = |other: f32| (1.0 - other - CENTER).max(SIDE);
        if files && event.split == outer {
            self.left = event
                .ratio
                .clamp(SIDE, limit(if settings { self.right } else { SIDE }));
            self.right = self.right.min(limit(self.left));
            self.grid.resize(outer, self.left);
        } else if settings && event.split == inner.unwrap_or(outer) {
            let available = if files { 1.0 - self.left } else { 1.0 };
            self.right = (available * (1.0 - event.ratio))
                .clamp(SIDE, limit(if files { self.left } else { SIDE }));
            self.left = self.left.min(limit(self.right));
        }
        if settings {
            // Anchor the right edge while dragging the catalog divider.
            let available = if files { 1.0 - self.left } else { 1.0 };
            self.grid
                .resize(inner.unwrap_or(outer), 1.0 - self.right / available);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::widget::pane_grid::Node;

    #[test]
    fn resizing_a_single_sidebar_survives_hiding_and_restoring_both() {
        for hidden in [Panel::Catalog, Panel::Parameters] {
            let mut panes = Panels::default();
            panes.toggle(hidden);
            let Node::Split { id, .. } = panes.grid.layout() else {
                panic!()
            };
            let ratio = if hidden == Panel::Catalog { 0.6 } else { 0.4 };
            panes.resize(ResizeEvent { split: *id, ratio });
            let visible = if hidden == Panel::Catalog {
                Panel::Parameters
            } else {
                Panel::Catalog
            };
            for panel in [visible, hidden, visible] {
                panes.toggle(panel);
            }
            let regions = panes
                .grid
                .layout()
                .pane_regions(0., 160., iced::Size::new(1000., 700.));
            let (pane, _) = panes.grid.iter().find(|(_, p)| **p == visible).unwrap();
            assert_eq!(regions[pane].width, 400.);
        }
    }

    #[test]
    fn dragging_each_divider_leaves_the_opposite_panel_in_place() {
        let mut panes = Panels::default();
        let Node::Split { id: left, b, .. } = panes.grid.layout() else {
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
        let original = widths(&panes.grid);
        panes.resize(ResizeEvent {
            split: left,
            ratio: 0.4,
        });
        let wider = widths(&panes.grid);
        assert!(wider[0] > original[0]);
        assert!(
            (wider[1] - original[1]).abs() <= 1.,
            "{original:?} -> {wider:?}"
        );
        panes.resize(ResizeEvent {
            split: right,
            ratio: 0.45,
        });
        let both = widths(&panes.grid);
        assert!(both[1] > wider[1]);
        assert_eq!(both[0], wider[0]);
    }
}
