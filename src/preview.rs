use crate::{
    media::{sample, Cache},
    timeline::Cuts,
};
use std::ops::Range;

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
