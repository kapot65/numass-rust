//! The cursor is always a physical frame. Only the slider uses a list position.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FrameMode {
    #[default]
    Matches,
    All,
    Empty,
}

#[derive(Default)]
pub(super) struct Navigation {
    pub empty: Vec<u32>,
    pub count: usize,
    pub current: Option<usize>,
    pub mode: FrameMode,
    pub matches: Vec<u32>,
}

impl Navigation {
    pub fn select(&mut self, matches: Vec<u32>) {
        self.matches = matches;
        self.current = self.next_or_last();
        if self.current.is_none() && self.mode == FrameMode::All {
            self.mode = FrameMode::Matches;
        }
    }

    // All frames expands the slider, but unmodified arrows still visit matches.
    pub fn targets(&self) -> &[u32] {
        match self.mode {
            FrameMode::Empty => &self.empty,
            FrameMode::Matches | FrameMode::All => &self.matches,
        }
    }

    fn next_or_last(&self) -> Option<usize> {
        let targets = self.targets();
        let current = self.current.unwrap_or(0);
        let i = targets.partition_point(|&x| (x as usize) < current);
        targets
            .get(i)
            .or_else(|| targets.last())
            .map(|&x| x as usize)
    }

    pub fn step(&self, forward: bool, physical: bool) -> Option<usize> {
        let current = self.current?;
        if physical {
            return current
                .checked_add_signed(if forward { 1 } else { -1 })
                .filter(|&i| i < self.count);
        }
        let targets = self.targets();
        let index = if forward {
            targets.partition_point(|&x| x as usize <= current)
        } else {
            targets
                .partition_point(|&x| (x as usize) < current)
                .checked_sub(1)?
        };
        targets.get(index).map(|&x| x as usize)
    }

    pub fn position(&self) -> Option<usize> {
        if self.mode == FrameMode::All {
            self.current
        } else {
            self.target_position()
        }
    }

    pub fn target_position(&self) -> Option<usize> {
        self.targets().binary_search(&(self.current? as u32)).ok()
    }

    pub fn slider_len(&self) -> usize {
        if self.mode == FrameMode::All {
            self.count
        } else {
            self.targets().len()
        }
    }

    pub fn slider_frame(&self, position: usize) -> usize {
        if self.mode == FrameMode::All {
            position
        } else {
            self.targets()[position] as usize
        }
    }

    pub fn set_mode(&mut self, mode: FrameMode) {
        self.mode = mode;
        self.current = if mode == FrameMode::All {
            self.current.or((self.count > 0).then_some(0))
        } else {
            self.next_or_last()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_band_keeps_current_then_prefers_next_then_last() {
        let mut nav = Navigation {
            count: 10,
            ..Default::default()
        };
        nav.select(vec![1, 5, 8]);
        assert_eq!(nav.current, Some(1));
        nav.current = Some(5);
        nav.select(vec![2, 5, 9]);
        assert_eq!(nav.current, Some(5));
        nav.select(vec![4, 9]);
        assert_eq!(nav.current, Some(9));
        nav.select(vec![1, 4]);
        assert_eq!(nav.current, Some(4));
    }

    #[test]
    fn arrows_are_strict_even_outside_matches_and_in_all_mode() {
        let mut nav = Navigation {
            count: 10,
            ..Default::default()
        };
        nav.select(vec![1, 5, 8]);
        assert_eq!(nav.step(false, false), None);
        assert_eq!(nav.step(true, false), Some(5));
        nav.current = nav.step(true, true);
        assert_eq!(nav.current, Some(2));
        assert_eq!(nav.position(), None);
        assert_eq!(nav.step(false, false), Some(1));
        nav.set_mode(FrameMode::All);
        assert_eq!(nav.position(), Some(2));
        assert_eq!(nav.step(true, false), Some(5));
        nav.current = Some(9);
        assert_eq!(nav.step(true, true), None);
        assert_eq!(nav.step(true, false), None);
        assert_eq!(nav.step(false, false), Some(8));
    }

    #[test]
    fn empty_mode_steps_and_seeks_only_empty_frames_unless_shift_is_held() {
        let mut nav = Navigation {
            count: 10,
            empty: vec![0, 4, 7],
            ..Default::default()
        };
        nav.select(vec![1, 5, 8]);
        nav.set_mode(FrameMode::Empty);
        assert_eq!(nav.current, Some(4));
        assert_eq!(nav.position(), Some(1));
        assert_eq!(nav.slider_frame(2), 7);
        assert_eq!(nav.step(false, false), Some(0));
        assert_eq!(nav.step(true, false), Some(7));
        nav.current = nav.step(true, true);
        assert_eq!(nav.current, Some(5));
        assert_eq!(nav.position(), None);
        assert_eq!(nav.step(false, false), Some(4));
        assert_eq!(nav.step(true, false), Some(7));
        nav.current = Some(7);
        nav.select(vec![]);
        assert_eq!(nav.current, Some(7));
        assert_eq!(nav.step(true, false), None);
        nav.set_mode(FrameMode::All);
        assert_eq!(nav.position(), Some(7));
        nav.set_mode(FrameMode::Matches);
        assert_eq!(nav.current, None);
    }

    #[test]
    fn empty_selection_requires_explicit_recovery() {
        let mut nav = Navigation {
            count: 3,
            current: Some(1),
            ..Default::default()
        };
        nav.select(vec![]);
        assert_eq!(nav.current, None);
        assert_eq!(nav.step(true, true), None);
        nav.set_mode(FrameMode::All);
        assert_eq!(nav.current, Some(0));
        assert_eq!(nav.step(true, false), None);
        assert_eq!(nav.step(true, true), Some(1));
        nav.set_mode(FrameMode::Matches);
        assert_eq!(nav.current, None);
        let mut empty = Navigation::default();
        empty.set_mode(FrameMode::All);
        assert_eq!(empty.current, None);
    }
}
