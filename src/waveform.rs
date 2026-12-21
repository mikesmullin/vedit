use crate::{media::sample, timeline::Window};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

#[cfg(test)]
const WIDTH: usize = 984;

pub struct Waveform {
    request: Sender<()>,
    updates: Receiver<(usize, Vec<u16>)>,
    envelope: Envelope,
    window: Option<Window>,
    columns: Vec<u16>,
}

impl Waveform {
    // Use an independent file handle so scanning never moves the playback cursor.
    pub fn new(mut pcm: File) -> Self {
        let (request, requests) = mpsc::channel();
        let (tx, updates) = mpsc::channel();
        thread::spawn(move || {
            let mut position = 0;
            while requests.recv().is_ok() {
                requests.try_iter().for_each(drop);
                match scan(&mut pcm, position) {
                    Ok(peaks) => {
                        let next = position + peaks.len().saturating_sub(1);
                        if tx.send((position, peaks)).is_err() {
                            break;
                        }
                        // Read the last, possibly incomplete block again next time.
                        position = next;
                    }
                    Err(err) => {
                        eprintln!("Waveform unavailable: {err}");
                        break;
                    }
                }
            }
        });
        Self {
            request,
            updates,
            envelope: Envelope::new(),
            window: None,
            columns: Vec::new(),
        }
    }

    pub fn refresh(&self) {
        let _ = self.request.send(());
    }

    // Playback moves the playhead on every frame, but usually leaves the
    // waveform unchanged. Only project the peaks again on pan, zoom or resize.
    pub fn visible(&mut self, window: Window, width: usize) -> &[u16] {
        if self.window != Some(window) || self.columns.len() != width {
            self.columns = self.envelope.columns(window, width);
            self.window = Some(window);
        }
        &self.columns
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        for (position, peaks) in self.updates.try_iter() {
            self.envelope.append(position, &peaks);
            self.window = None;
            changed = true;
        }
        changed
    }
}

// One peak per 16 stereo samples, plus progressively coarser levels.
const BLOCK: u64 = 16;
const GROUP: u64 = 8;

fn scan(pcm: &mut File, position: usize) -> io::Result<Vec<u16>> {
    let offset = position as u64 * BLOCK;
    let mut remaining = (pcm.metadata()?.len() / 4).saturating_sub(offset);
    pcm.seek(SeekFrom::Start(offset * 4))?;
    let mut peaks = vec![];
    let mut bytes = [0u8; 65536];
    while remaining > 0 {
        let count = remaining.min(bytes.len() as u64 / 4) as usize;
        pcm.read_exact(&mut bytes[..count * 4])?;
        for block in bytes[..count * 4].chunks(BLOCK as usize * 4) {
            let peak = block
                .as_chunks::<2>()
                .0
                .iter()
                .map(|s| i16::from_le_bytes(*s).unsigned_abs())
                .max()
                .unwrap();
            peaks.push(peak);
        }
        remaining -= count as u64;
    }
    Ok(peaks)
}

// Keep the index on the UI thread so panning never displays a blank frame.
struct Envelope {
    levels: Vec<Vec<u16>>,
}

impl Envelope {
    fn new() -> Self {
        Self {
            levels: vec![vec![]],
        }
    }

    fn append(&mut self, position: usize, peaks: &[u16]) {
        self.levels[0].truncate(position);
        self.levels[0].extend_from_slice(peaks);
        // Recompute only newly appended blocks and the previous partial tail.
        let mut level = 0;
        while self.levels[level].len() > GROUP as usize {
            if self.levels.len() == level + 1 {
                self.levels.push(vec![]);
            }
            let (lower, upper) = self.levels.split_at_mut(level + 1);
            let coarse = &mut upper[0];
            coarse.pop();
            let from = coarse.len() * GROUP as usize;
            coarse.extend(
                lower[level][from..]
                    .chunks(GROUP as usize)
                    .map(|chunk| *chunk.iter().max().unwrap()),
            );
            level += 1;
        }
    }

    fn columns(&self, window: Window, width: usize) -> Vec<u16> {
        let start = sample(window.start);
        let length = sample(window.span).max(1);
        let mut level = 0;
        let mut block = BLOCK;
        while level + 1 < self.levels.len() && block * GROUP * width as u64 * 2 <= length {
            level += 1;
            block *= GROUP;
        }
        let mut columns = vec![0u16; width];
        let peaks = &self.levels[level];
        // A peak can cover several columns on a wide, deeply zoomed timeline.
        for (x, column) in columns.iter_mut().enumerate() {
            let from = start + x as u64 * length / width as u64;
            let to = start + (x + 1) as u64 * length / width as u64;
            let first = (from / block) as usize;
            let end = (to.max(from + 1).div_ceil(block) as usize).min(peaks.len());
            if first < end {
                *column = *peaks[first..end].iter().max().unwrap();
            }
        }
        columns
    }
}

#[test]
fn progressive_stereo_peaks() -> io::Result<()> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new()?;
    let mut reader = File::open(file.path())?;
    let mut envelope = Envelope::new();
    file.write_all(&[0, 0, 0, 128])?;
    file.write_all(&vec![0; 4 * 23999])?;
    let from = envelope.levels[0].len().saturating_sub(1);
    envelope.append(from, &scan(&mut reader, from)?);
    let first = envelope.columns(
        Window {
            start: 0,
            span: 1_000_000,
        },
        WIDTH,
    );
    assert_eq!(first[0], 32768);
    assert_eq!(first[WIDTH / 2], 0);
    file.write_all(&[255, 127, 0, 0])?;
    file.write_all(&vec![0; 4 * 23999])?;
    let from = envelope.levels[0].len().saturating_sub(1);
    envelope.append(from, &scan(&mut reader, from)?);
    let second = envelope.columns(
        Window {
            start: 0,
            span: 1_000_000,
        },
        WIDTH,
    );
    assert_eq!(second[0], 32768);
    assert_eq!(second[WIDTH / 2], 32767);
    let zoomed = envelope.columns(
        Window {
            start: 250_000,
            span: 500_000,
        },
        WIDTH,
    );
    assert_eq!(zoomed[0], 0);
    assert_eq!(zoomed[WIDTH / 2], 32767);
    Ok(())
}

#[test]
fn wide_zoom_fills_columns_between_peaks() {
    let mut envelope = Envelope::new();
    let mut data = vec![500; 1500];
    data[750] = 30000;
    envelope.append(0, &data);
    let window = Window {
        start: 0,
        span: 500_000,
    };
    let columns = envelope.columns(window, 4500);
    assert_eq!(&columns[2249..2254], &[500, 30000, 30000, 30000, 500]);
    assert!(!columns.contains(&0));
}

#[test]
fn zoom_separates_peaks_inside_one_overview_pixel() {
    let mut envelope = Envelope::new();
    // 60 seconds, 3000 blocks per second. Peaks are 20 ms apart.
    let mut data = vec![0; 180_000];
    data[90_000] = 10000;
    data[90_060] = 30000;
    envelope.append(0, &data);
    let overview = envelope.columns(
        Window {
            start: 0,
            span: 60_000_000,
        },
        WIDTH,
    );
    assert_eq!(overview[WIDTH / 2], 30000);
    let detail = envelope.columns(
        Window {
            start: 29_750_000,
            span: 500_000,
        },
        WIDTH,
    );
    assert_eq!(detail[WIDTH / 2], 10000);
    assert_eq!(detail[WIDTH / 2 + 39], 30000);
}
