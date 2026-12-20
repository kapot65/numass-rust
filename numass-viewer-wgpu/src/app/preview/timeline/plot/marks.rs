use super::{Color, Dot, Frame, LEFT, Plot, Point, Range, Size, Target};
use numass_viewer_core::inspection::timeline::{
    COLUMNS, DensityRows, FRAME_COLUMNS, ROWS, density_column,
};

const DOT_RADIUS: f32 = 1.75;
const TICK_RADIUS: f32 = 0.5;

struct Cell {
    x: Range<f32>,
    y: Range<f32>,
}

fn frame_alpha(count: u32, peak: u32) -> f32 {
    // Reserve contrast for sparse columns even next to a burst.
    0.25 + 0.75 * count as f32 / peak as f32
}

#[test]
fn dense_frames_still_differ_above_thirty_per_column() {
    let alpha = |n| frame_alpha(n, 2000);
    assert!(alpha(2) > 0. && alpha(50) < alpha(100));
    assert!(alpha(100) < alpha(1500) && alpha(1500) < alpha(2000));
    assert_eq!(alpha(2000), 1.);
}

impl Cell {
    fn draw(&self, frame: &mut Frame, tint: Color, alpha: f32) {
        frame.fill_rectangle(
            Point::new(self.x.start, self.y.start),
            Size::new(self.x.end - self.x.start, self.y.end - self.y.start),
            tint.scale_alpha(alpha),
        );
    }
}

impl Plot<'_> {
    // Match core's integer projection before converting to canvas coordinates.
    // Adjacent cells share edges even when a column is narrower than a pixel.
    fn column(&self, time: i128, columns: usize) -> Option<Range<f32>> {
        let window = &self.data.window;
        if !window.contains(&time) {
            return None;
        }
        let column = density_column(time, window, columns);
        let edge = |i: usize| LEFT + self.width * i as f32 / columns as f32;
        Some(edge(column)..edge(column + 1))
    }

    fn in_column(&self, column: &Range<f32>, x: f32) -> bool {
        // A visible timestamp just before window.end may round to the right edge.
        column.contains(&x) || (x == LEFT + self.width && x == column.end)
    }

    fn bundle_cell(&self, dot: &Dot) -> Option<Cell> {
        // An aggregate carries its peak's coordinates, not the center of the cell.
        let x = self.column(dot.time_ns, COLUMNS)?;
        let a = &self.data.amplitude;
        if !(a.start..=a.end).contains(&dot.amplitude) {
            return None;
        }
        let row = DensityRows::new(a).index(dot.amplitude);
        let height = self.bundle.end - self.bundle.start;
        let edge = |i: usize| {
            if i == ROWS {
                self.bundle.start
            } else {
                self.bundle.end - height * i as f32 / ROWS as f32
            }
        };
        Some(Cell {
            x,
            y: edge(row + 1)..edge(row),
        })
    }

    pub(super) fn draw_marks(&self, frame: &mut Frame, primary: Color, colors: &[Color; 256]) {
        if let Some(track) = &self.frames {
            let peak = self.data.frames.iter().map(|m| m.count).max().unwrap_or(1);
            for mark in &self.data.frames {
                if mark.frame.is_some() {
                    if let Some(x) = self.visible_x(mark.time_ns) {
                        frame.fill_rectangle(
                            Point::new(x - TICK_RADIUS, track.start),
                            Size::new(2. * TICK_RADIUS, track.end - track.start),
                            primary,
                        );
                    }
                } else if let Some(x) = self.column(mark.time_ns, FRAME_COLUMNS) {
                    Cell {
                        x,
                        y: track.clone(),
                    }
                    .draw(frame, primary, frame_alpha(mark.count, peak));
                }
            }
        }
        // Paint context first so dense out-of-band cells never cover a match.
        for matched in [false, true] {
            for dot in self.data.events.iter().filter(|dot| dot.matched == matched) {
                let tint =
                    colors[dot.channel as usize].scale_alpha(if matched { 1. } else { 0.32 });
                if dot.frame.is_some() {
                    if let Some(p) = self.point(dot) {
                        frame.fill_rectangle(
                            Point::new(p.x - DOT_RADIUS, p.y - DOT_RADIUS),
                            Size::new(2. * DOT_RADIUS, 2. * DOT_RADIUS),
                            tint,
                        );
                    }
                } else if let Some(cell) = self.bundle_cell(dot) {
                    let alpha = (0.42 + 0.12 * (dot.count as f32).log2()).min(1.);
                    cell.draw(frame, tint, alpha);
                }
            }
        }
    }

    pub(super) fn pick_frame(&self, x: f32) -> Option<Target> {
        let mut nearest = None;
        let mut radius = 3.;
        let dense = self.data.frames.iter().any(|mark| mark.frame.is_none());
        for mark in &self.data.frames {
            // In mixed views even singleton ticks must not snap across an empty column.
            if dense
                && !self
                    .column(mark.time_ns, FRAME_COLUMNS)
                    .is_some_and(|column| self.in_column(&column, x))
            {
                continue;
            }
            let Some(index) = mark.frame else {
                return Some(Target::Density { count: mark.count });
            };
            let Some(at) = self.visible_x(mark.time_ns) else {
                continue;
            };
            let distance = (x - at).abs();
            if distance <= radius {
                nearest = Some(Target::Frame {
                    index: index as usize,
                    channel: None,
                });
                radius = distance;
            }
        }
        nearest
    }

    pub(super) fn pick_event(&self, point: Point) -> Option<Target> {
        let dense = self.data.events.iter().any(|dot| dot.frame.is_none());
        let mut density = None;
        let mut nearest = None;
        let mut best = 7. * 7.;

        for dot in &self.data.events {
            if let Some(index) = dot.frame {
                let Some(p) = self.point(dot) else { continue };
                let dx = (point.x - p.x).abs();
                let dy = (point.y - p.y).abs();
                if dense && dx.max(dy) > DOT_RADIUS {
                    continue;
                }
                let distance = dx * dx + dy * dy;
                if distance < best || (distance == best && (nearest.is_none() || dot.matched)) {
                    best = distance;
                    nearest = Some(Target::Frame {
                        index: index as usize,
                        channel: Some(dot.channel),
                    });
                }
            } else {
                let Some(cell) = self.bundle_cell(dot) else {
                    continue;
                };
                // Amplitude increases upwards: the lower amplitude edge is inclusive.
                if self.in_column(&cell.x, point.x)
                    && point.y <= cell.y.end
                    && (point.y > cell.y.start
                        || (point.y == self.bundle.start && cell.y.start == self.bundle.start))
                {
                    density = Some(Target::Density { count: dot.count });
                    if dot.matched {
                        return density;
                    }
                }
            }
        }
        density.or(nearest)
    }
}
