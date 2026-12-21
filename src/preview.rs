use crate::{
    media::{sample, Cache},
    timeline::Cuts,
};
use std::{ops::Range, time::Instant};

// Integer quarter steps keep the clock and the audio queue on the same scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speed(u8);

impl Speed {
    pub const NORMAL: Self = Self(4);
    pub const DOUBLE: Self = Self(8);
    pub const TRIPLE: Self = Self(12);
    pub const QUADRUPLE: Self = Self(16);
    pub const HOLD: Self = Self(0);

    pub fn adjust(self, steps: i8) -> Self {
        Self(self.0.saturating_add_signed(steps).min(40))
    }

    pub fn scale(self, units: u64) -> u64 {
        units * u64::from(self.0) / 4
    }

    pub fn factor(self) -> f32 {
        f32::from(self.0) / 4.0
    }
}

#[derive(Clone, Copy)]
pub struct Clock {
    start: Instant,
    base: u64,
    speed: Speed,
}

impl Clock {
    pub fn new(start: Instant, base: u64, speed: Speed) -> Self {
        Self { start, base, speed }
    }

    pub fn position(self, now: Instant) -> u64 {
        self.base + self.speed.scale((now - self.start).as_micros() as u64)
    }

    pub fn change_speed(&mut self, now: Instant, speed: Speed) {
        // Preserve the exact point within the frame, even on long VFR frames.
        *self = Self::new(now, self.position(now), speed);
    }
}

#[test]
fn quarter_steps_stop_at_both_limits() {
    let mut speed = Speed::HOLD;
    assert_eq!(speed.adjust(-1), speed);
    for step in 1..=40 {
        speed = speed.adjust(1);
        assert_eq!(speed.scale(1_000_000), step * 250_000);
    }
    assert_eq!(speed.adjust(1), speed);
    assert_eq!(speed.adjust(-1).factor(), 9.75);
}

#[test]
fn speed_changes_preserve_position_and_hold() {
    use std::time::Duration;
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let mut clock = Clock::new(start, 123, Speed::DOUBLE);
    clock.change_speed(at(50), Speed::NORMAL.adjust(-3));
    assert_eq!(clock.position(at(50)), 100_123);
    clock.change_speed(at(150), Speed::HOLD);
    assert_eq!(clock.position(at(5000)), 125_123);
    clock.change_speed(at(5000), Speed::TRIPLE);
    assert_eq!(clock.position(at(5010)), 155_123);
}

#[derive(Default)]
pub struct Preview {
    pub video: Splices,
    pub audio: Splices,
    pub end_cursor: Option<usize>,
}

impl Preview {
    pub fn new(cache: &Cache, cuts: &Cuts, keep: bool) -> Self {
        // With no selection yet, allow the full source to be auditioned.
        let ranges = cuts.output(cache.len(), keep && !cuts.marks.is_empty());
        let mut preview = Self::default();
        for frames in ranges {
            let start = cache.time(frames.start);
            let end = cache.time(frames.end);
            preview.video.push(start..end);
            preview.audio.push(sample(start)..sample(end));
            // Preserve the exclusive EOF boundary for marking the final frame.
            preview.end_cursor = Some(if frames.end == cache.len() {
                frames.end
            } else {
                frames.end - 1
            });
        }
        preview
    }
}

// Use the same mapping in presentation microseconds and PCM sample frames.
// Round audio boundaries individually, matching FFmpeg's atrim on export.
#[derive(Default)]
pub struct Splices {
    segments: Vec<Segment>,
    pub duration: u64,
}

struct Segment {
    source: Range<u64>,
    output: Range<u64>,
}

impl Splices {
    fn push(&mut self, source: Range<u64>) {
        let start = self.duration;
        self.duration += source.end - source.start;
        self.segments.push(Segment {
            source,
            output: start..self.duration,
        });
    }

    // A seek inside a removed region lands at the next retained frame.
    pub fn position(&self, source: u64) -> u64 {
        let i = self.segments.partition_point(|s| s.source.end <= source);
        self.segments.get(i).map_or(self.duration, |s| {
            s.output.start + source.saturating_sub(s.source.start)
        })
    }

    // Limit each read to one contiguous piece of the original media.
    pub fn source(&self, position: u64) -> Option<Range<u64>> {
        let i = self.segments.partition_point(|s| s.output.end <= position);
        let s = self.segments.get(i)?;
        Some(s.source.start + (position - s.output.start)..s.source.end)
    }
}

#[test]
fn skips_gaps_in_both_directions() {
    let mut map = Splices::default();
    map.push(10..13);
    map.push(25..30);
    map.push(40..42);
    assert_eq!(map.duration, 10);
    assert_eq!(map.position(0), 0);
    assert_eq!(map.source(0), Some(10..13));
    assert_eq!(map.source(2), Some(12..13));
    assert_eq!(map.source(3), Some(25..30));
    assert_eq!(map.position(13), 3);
    assert_eq!(map.position(24), 3);
    assert_eq!(map.position(26), 4);
    assert_eq!(map.source(9), Some(41..42));
    assert_eq!(map.source(10), None);
    assert_eq!(map.position(45), 10);
}
