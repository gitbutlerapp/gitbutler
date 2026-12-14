//! Where the selection has been, for the location bar's Back and Forward, as a browser's: each
//! place it leaves goes on the way back, and going somewhere new drops the way forward.

/// How many places back are kept: the oldest goes past it.
const KEPT: usize = 100;

/// The places behind the selection and, once it's gone back, ahead of it.
#[derive(Debug, Clone)]
pub struct History<T> {
    back: Vec<T>,
    forward: Vec<T>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self {
            back: Vec::new(),
            forward: Vec::new(),
        }
    }
}

impl<T: Clone + PartialEq> History<T> {
    /// The selection left `from` for somewhere new: it goes on the way back, and the way
    /// forward is gone.
    pub fn left(&mut self, from: T) {
        if self.back.last() != Some(&from) {
            self.back.push(from);
        }
        if self.back.len() > KEPT {
            self.back.remove(0);
        }
        self.forward.clear();
    }

    /// The nearest place `back` (or forward) that `fits`, other than `here`.
    pub fn next(&self, back: bool, here: Option<&T>, fits: impl Fn(&T) -> bool) -> Option<&T> {
        self.way(back)
            .iter()
            .rev()
            .find(|place| Some(*place) != here && fits(place))
    }

    /// Go `back` (or forward) to the nearest place that `fits`, from `here`: the places passed on
    /// the way, which no longer fit, are dropped, and `here` goes on the other way. The place
    /// gone to, if there's one.
    pub fn travel(&mut self, back: bool, here: Option<T>, fits: impl Fn(&T) -> bool) -> Option<T> {
        let at = (self.way(back).iter())
            .rposition(|place| Some(place) != here.as_ref() && fits(place))?;
        let way = self.way_mut(back);
        let to = way.drain(at..).next()?;
        if let Some(here) = here {
            let other = self.way_mut(!back);
            if other.last() != Some(&here) {
                other.push(here);
            }
        }
        Some(to)
    }

    fn way(&self, back: bool) -> &Vec<T> {
        match back {
            true => &self.back,
            false => &self.forward,
        }
    }

    fn way_mut(&mut self, back: bool) -> &mut Vec<T> {
        match back {
            true => &mut self.back,
            false => &mut self.forward,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::History;

    fn walked(places: &[u32]) -> History<u32> {
        let mut history = History::default();
        for pair in places.windows(2) {
            if let [from, _] = pair {
                history.left(*from);
            }
        }
        history
    }

    #[test]
    fn back_then_forward_returns() {
        let mut history = walked(&[1, 2, 3]);
        assert_eq!(
            history.travel(true, Some(3), |_| true),
            Some(2),
            "back steps to the last left"
        );
        assert_eq!(
            history.travel(true, Some(2), |_| true),
            Some(1),
            "and on to the one before"
        );
        assert_eq!(
            history.travel(true, Some(1), |_| true),
            None,
            "nothing is before the first"
        );
        assert_eq!(
            history.travel(false, Some(1), |_| true),
            Some(2),
            "forward retraces the way"
        );
        assert_eq!(
            history.travel(false, Some(2), |_| true),
            Some(3),
            "to where it started"
        );
        assert_eq!(
            history.next(false, Some(&3), |_| true),
            None,
            "and no further"
        );
    }

    #[test]
    fn going_somewhere_new_drops_the_way_forward() {
        let mut history = walked(&[1, 2, 3]);
        history.travel(true, Some(3), |_| true);
        history.left(2);
        assert_eq!(
            history.next(false, Some(&4), |_| true),
            None,
            "a new place ends the way forward"
        );
        assert_eq!(
            history.next(true, Some(&4), |_| true),
            Some(&2),
            "and leaves the way back"
        );
    }

    #[test]
    fn places_gone_are_passed_and_dropped() {
        let mut history = walked(&[1, 2, 3, 4]);
        assert_eq!(
            history.travel(true, Some(4), |place| *place != 3),
            Some(2),
            "3 is gone, so back skips it"
        );
        assert_eq!(
            history.travel(false, Some(2), |_| true),
            Some(4),
            "and coming forward, it's not on the way"
        );
    }

    #[test]
    fn only_so_many_are_kept() {
        let places: Vec<u32> = (0..=super::KEPT as u32 + 10).collect();
        let history = walked(&places);
        assert_eq!(
            history.back.len(),
            super::KEPT,
            "the oldest go past the limit"
        );
        assert_eq!(history.back.first(), Some(&10), "from the start");
    }
}
