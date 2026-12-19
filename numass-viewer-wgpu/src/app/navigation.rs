//! The cursor is always a physical frame. Only the slider uses a list position.
#[derive(Default)]
pub(super) struct Navigation {
    pub count: usize,
    pub current: Option<usize>,
    pub all: bool,
    pub matches: Vec<u32>,
}

impl Navigation {
    pub fn select(&mut self, matches: Vec<u32>) {
        self.matches = matches;
        self.current = self.next_or_last();
        if self.current.is_none() {
            self.all = false;
        }
    }

    fn next_or_last(&self) -> Option<usize> {
        let current = self.current.unwrap_or(0);
        let i = self.matches.partition_point(|&x| (x as usize) < current);
        self.matches
            .get(i)
            .or_else(|| self.matches.last())
            .map(|&x| x as usize)
    }

    pub fn step(&self, forward: bool, physical: bool) -> Option<usize> {
        let current = self.current?;
        if physical {
            return current
                .checked_add_signed(if forward { 1 } else { -1 })
                .filter(|&i| i < self.count);
        }
        let index = if forward {
            self.matches.partition_point(|&x| x as usize <= current)
        } else {
            self.matches
                .partition_point(|&x| (x as usize) < current)
                .checked_sub(1)?
        };
        self.matches.get(index).map(|&x| x as usize)
    }

    pub fn position(&self) -> Option<usize> {
        if self.all {
            self.current
        } else {
            self.match_position()
        }
    }

    pub fn match_position(&self) -> Option<usize> {
        self.matches.binary_search(&(self.current? as u32)).ok()
    }

    pub fn set_all(&mut self, all: bool) {
        self.all = all;
        self.current = if all {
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
        nav.set_all(true);
        assert_eq!(nav.position(), Some(2));
        assert_eq!(nav.step(true, false), Some(5));
        nav.current = Some(9);
        assert_eq!(nav.step(true, true), None);
        assert_eq!(nav.step(true, false), None);
        assert_eq!(nav.step(false, false), Some(8));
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
        nav.set_all(true);
        assert_eq!(nav.current, Some(0));
        assert_eq!(nav.step(true, false), None);
        assert_eq!(nav.step(true, true), Some(1));
        nav.set_all(false);
        assert_eq!(nav.current, None);
        let mut empty = Navigation::default();
        empty.set_all(true);
        assert_eq!(empty.current, None);
    }
}
