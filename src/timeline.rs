use std::ops::Range;

#[derive(Default)]
pub struct Cuts {
    pub pending: Option<usize>,
    pub marks: Vec<Range<usize>>,
    history: Vec<Edit>,
}

enum Edit {
    Added,
    Removed(usize, Range<usize>),
}

impl Cuts {
    pub fn mark(&mut self, at: usize) {
        match self.pending {
            Some(start) if start != at => {
                self.add_range(start.min(at)..start.max(at));
                self.pending = None;
            }
            _ => self.pending = Some(at),
        }
    }

    // The selection remains visible after Space. A second press must not
    // add a duplicate mark or open a new range at the playhead.
    pub fn mark_selection(&mut self, range: &Range<usize>) -> bool {
        if range.is_empty() || self.marks.contains(range) {
            return false;
        }
        self.add_range(range.clone());
        true
    }

    fn add_range(&mut self, range: Range<usize>) {
        self.history.push(Edit::Added);
        self.marks.push(range);
    }

    pub fn remove_at(&mut self, at: usize) -> Option<Range<usize>> {
        let index = self.marks.iter().rposition(|r| r.contains(&at))?;
        let range = self.marks.remove(index);
        self.history.push(Edit::Removed(index, range.clone()));
        Some(range)
    }

    // Return whether the completed ranges changed.
    pub fn undo(&mut self) -> bool {
        if self.pending.take().is_some() {
            return false;
        }
        match self.history.pop() {
            Some(Edit::Added) => {
                self.marks.pop();
            }
            Some(Edit::Removed(index, r)) => self.marks.insert(index, r),
            None => return false,
        }
        true
    }

    // Preserve insertion order for undo. Merge only when computing the output.
    pub fn output(&self, end: usize, keep: bool) -> Vec<Range<usize>> {
        let mut sorted = self.marks.clone();
        sorted.sort_by_key(|r| r.start);
        let mut merged: Vec<Range<usize>> = Vec::new();
        for r in sorted {
            match merged.last_mut() {
                Some(last) if last.end >= r.start => last.end = last.end.max(r.end),
                _ => merged.push(r),
            }
        }
        if keep {
            return merged;
        }
        let mut result = vec![];
        let mut cursor = 0;
        for r in merged {
            if cursor < r.start {
                result.push(cursor..r.start);
            }
            cursor = r.end;
        }
        if cursor < end {
            result.push(cursor..end);
        }
        result
    }
}

#[test]
fn marking_a_selection_is_one_complete_undoable_edit() {
    let mut cuts = Cuts::default();
    let selected = 3..8;
    assert!(!cuts.mark_selection(&(7..7)));
    assert!(!cuts.undo());
    assert!(cuts.mark_selection(&selected));
    assert!(!cuts.mark_selection(&selected));
    assert_eq!(cuts.pending, None);
    assert_eq!(cuts.output(20, false), [0..3, 8..20]);
    assert_eq!(cuts.marks.as_slice(), std::slice::from_ref(&selected));
    assert!(cuts.undo());
    assert!(cuts.marks.is_empty());
    cuts.mark(1);
    assert!(cuts.mark_selection(&selected));
    assert_eq!(cuts.pending, Some(1));
}

#[test]
fn reverse_overlap_adjacent_and_undo() {
    let mut cuts = Cuts::default();
    for i in [8, 4, 2, 5, 8, 9, 1, 1] {
        cuts.mark(i);
    }
    assert_eq!(cuts.pending, Some(1));
    cuts.undo();
    assert_eq!(cuts.output(10, false), vec![0..2, 9..10]);
    assert_eq!(
        cuts.output(10, true).as_slice(),
        std::slice::from_ref(&(2..9))
    );
    cuts.undo();
    assert_eq!(cuts.output(10, false), vec![0..2, 8..10]);
}

/// Visible time interval in microseconds. Edits always use source frame numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Window {
    pub start: u64,
    pub span: u64,
}

impl Window {
    pub fn end(self) -> u64 {
        self.start + self.span
    }
    pub fn contains_range(self, a: u64, b: u64) -> bool {
        a < self.end() && b > self.start
    }
}

#[derive(Default)]
pub struct Zoom {
    level: u32,
    pub window: Window,
}

impl Zoom {
    pub fn update(&mut self, steps: i32, at: u64, duration: u64) {
        const MIN: u64 = 500_000;
        // 100 units double magnification. Accumulate integer units so small
        // steps are reversible without rounding the span on every tick.
        const UNITS: f64 = 100.0;
        let max = ((duration as f64 / MIN as f64).log2() * UNITS).ceil() as u32;
        self.level = self.level.saturating_add_signed(steps).min(max);
        let scale = (self.level as f64 / UNITS).exp2();
        let span = ((duration as f64 / scale).round() as u64)
            .max(MIN)
            .min(duration);
        let edge = span / 10;
        let old = self.window;
        // Keep the timeline still during fine adjustments. Page only when the
        // playhead approaches a movable edge, or when changing magnification.
        if span != old.span
            || old.end() > duration
            || (old.start > 0 && at < old.start + edge)
            || (old.end() < duration && at > old.end() - edge)
        {
            self.window = Window {
                start: at.saturating_sub(span / 2).min(duration - span),
                span,
            };
        }
    }
}

#[test]
fn zoom_follows_cursor_and_resets() {
    let mut zoom = Zoom::default();
    zoom.update(200, 4_000_000, 8_000_000);
    assert_eq!(
        zoom.window,
        Window {
            start: 3_000_000,
            span: 2_000_000
        }
    );
    zoom.update(0, 4_100_000, 8_000_000);
    assert_eq!(zoom.window.start, 3_000_000);
    zoom.update(0, 7_900_000, 8_000_000);
    assert_eq!(zoom.window.end(), 8_000_000);
    zoom.update(500, 0, 8_000_000);
    assert_eq!(
        zoom.window,
        Window {
            start: 0,
            span: 500_000
        }
    );
    zoom.update(i32::MIN, 1, 8_000_000);
    assert_eq!(zoom.window.span, 8_000_000);
}

#[test]
fn zoom_ratios_are_reversible() {
    for step in [1, 10, 100] {
        let mut zoom = Zoom::default();
        for _ in 0..100 / step {
            zoom.update(step, 4_000_000, 8_000_000);
            assert!(zoom.window.span < 8_000_000);
        }
        assert_eq!(zoom.window.span, 4_000_000);
        zoom.update(-100, 4_000_000, 8_000_000);
        assert_eq!(zoom.window.span, 8_000_000);
    }
}

#[test]
fn remove_under_cursor_preserves_other_marks() {
    let mut cuts = Cuts::default();
    for frame in [3, 6, 12, 8, 4, 7] {
        cuts.mark(frame);
    }
    assert_eq!(cuts.remove_at(7), None);
    assert_eq!(cuts.remove_at(4), Some(4..7));
    assert_eq!(cuts.remove_at(3), Some(3..6));
    assert_eq!(cuts.output(15, false), vec![0..8, 12..15]);
    assert!(cuts.undo());
    assert_eq!(cuts.marks, vec![3..6, 8..12]);
    assert!(cuts.undo());
    assert_eq!(cuts.marks, vec![3..6, 8..12, 4..7]);
}
