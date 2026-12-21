use crate::media::{sample, Cache, RATE};
use crate::preview::{Speed, Splices};
use anyhow::{anyhow, Result};
use sdl2::audio::{AudioQueue, AudioSpecDesired};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

enum Output {
    #[cfg(target_os = "linux")]
    Mixer(crate::mixer::Mixer),
    Sdl(AudioQueue<i16>),
}

pub struct Sound {
    device: Output,
    next: u64,
    overlap: Vec<i16>,
}

fn read(file: &mut File, start: u64, count: usize, reverse: bool) -> Result<Vec<i16>> {
    file.seek(SeekFrom::Start(start * 4))?;
    let mut bytes = vec![0; count * 4];
    let size = file.read(&mut bytes)?;
    let mut pcm = Vec::with_capacity(count * 2);
    for i in 0..size / 4 {
        let j = 4 * if reverse { size / 4 - 1 - i } else { i };
        pcm.push(i16::from_le_bytes([bytes[j], bytes[j + 1]]));
        pcm.push(i16::from_le_bytes([bytes[j + 2], bytes[j + 3]]));
    }
    Ok(pcm)
}

// Emit 20 ms at the device rate. Move the input window by a different
// distance at each speed, leaving the pitch within each window unchanged.
const BLOCK: u64 = RATE / 50;
const FADE: usize = BLOCK as usize / 2;

fn stretch(mut pcm: Vec<i16>, overlap: &mut Vec<i16>) -> Vec<i16> {
    let len = BLOCK as usize * 2;
    // Find the closest waveform match within 10 ms of the intended splice.
    // Compare every fourth stereo pair, but align to a single sample frame.
    let frames = pcm.as_chunks::<2>().0;
    let tail = overlap.as_chunks::<2>().0;
    let search = frames.len().saturating_sub(BLOCK as usize + FADE).min(FADE);
    let offset = if overlap.is_empty() {
        0
    } else {
        (0..=search)
            .min_by_key(|&i| {
                tail.iter()
                    .zip(&frames[i..])
                    .step_by(4)
                    .map(|(a, b)| u32::from(a[0].abs_diff(b[0])) + u32::from(a[1].abs_diff(b[1])))
                    .sum::<u32>()
            })
            .unwrap()
    };
    pcm.copy_within(offset * 2.., 0);
    pcm.resize(len + FADE * 2, 0);
    for (i, (out, &prev)) in pcm.iter_mut().zip(overlap.iter()).enumerate() {
        let weight = (i / 2) as i32;
        *out = ((i32::from(prev) * (FADE as i32 - weight) + i32::from(*out) * weight) / FADE as i32)
            as i16;
    }
    overlap.clear();
    overlap.extend_from_slice(&pcm[len..]);
    pcm.truncate(len);
    pcm
}

// Fill across edits in advance so the device never queues removed samples.
pub(crate) fn preview_pcm(
    file: &mut File,
    map: &Splices,
    mut pos: u64,
    end: u64,
) -> Result<Vec<i16>> {
    let mut pcm = Vec::new();
    while pos < end {
        let Some(range) = map.source(pos) else { break };
        let count = (range.end - range.start).min(end - pos);
        let data = read(file, range.start, count as usize, false)?;
        let frames = data.len() as u64 / 2;
        pcm.extend(data);
        pos += frames;
        if frames < count {
            break;
        }
    }
    Ok(pcm)
}

impl Sound {
    pub fn new(sdl: &sdl2::Sdl) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        if std::env::var_os("SDL_AUDIODRIVER").is_none() {
            return Ok(Self {
                device: Output::Mixer(crate::mixer::Mixer::new()),
                next: 0,
                overlap: Vec::new(),
            });
        }
        let spec = AudioSpecDesired {
            freq: Some(RATE as i32),
            channels: Some(2),
            samples: Some(256),
        };
        let device = sdl.audio()?.open_queue(None, &spec)?;
        device.resume();
        Ok(Self {
            device: Output::Sdl(device),
            next: 0,
            overlap: Vec::new(),
        })
    }

    pub fn connected(&self) -> bool {
        match &self.device {
            #[cfg(target_os = "linux")]
            Output::Mixer(m) => m.connected(),
            Output::Sdl(_) => true,
        }
    }
    fn push(&self, data: &[i16]) -> Result<()> {
        match &self.device {
            #[cfg(target_os = "linux")]
            Output::Mixer(m) => {
                m.push(data);
                Ok(())
            }
            Output::Sdl(d) => d.queue_audio(data).map_err(|e| anyhow!(e)),
        }
    }
    pub fn stop(&mut self) {
        match &self.device {
            #[cfg(target_os = "linux")]
            Output::Mixer(m) => m.clear(),
            Output::Sdl(d) => d.clear(),
        }
        self.next = 0;
        self.overlap.clear();
    }
    pub fn jog(&mut self, cache: &mut Cache, at: usize, reverse: bool) -> Result<()> {
        self.stop();
        let start = sample(cache.time(at));
        let count = (sample(cache.time(at + 1)) - start).min(RATE / 10);
        let Some(file) = &mut cache.pcm else {
            return Ok(());
        };
        let mut pcm = read(file, start, count as usize, reverse)?;
        // Taper the ends of an isolated frame to avoid clicks.
        let len = pcm.len();
        for (i, x) in pcm.iter_mut().enumerate() {
            *x = (*x as i32 * i.min(len - 1 - i).min(192) as i32 / 192) as i16;
        }
        self.push(&pcm)
    }
    pub fn play(
        &mut self,
        cache: &mut Cache,
        map: &Splices,
        time: u64,
        speed: Speed,
    ) -> Result<()> {
        let now = sample(time);
        if speed == Speed::HOLD || !self.connected() {
            return Ok(());
        }
        let mut queued = match &self.device {
            #[cfg(target_os = "linux")]
            Output::Mixer(m) => m.frames(),
            Output::Sdl(d) => d.size() as u64 / 4,
        };
        // The queue counts device frames. The cursor counts edited input frames.
        if self.next.abs_diff(now + speed.scale(queued)) > speed.scale(RATE / 40) || queued == 0 {
            self.stop();
            self.next = now;
            queued = 0;
        }
        let Some(file) = &mut cache.pcm else {
            return Ok(());
        };
        while queued < 2 * BLOCK && self.next < map.duration {
            let normal = speed == Speed::NORMAL;
            let read_len = if normal { BLOCK } else { 2 * BLOCK };
            let mut data = preview_pcm(file, map, self.next, self.next + read_len)?;
            if data.is_empty() {
                break;
            }
            if normal {
                self.next += data.len() as u64 / 2;
            } else {
                data = stretch(data, &mut self.overlap);
                self.next += speed.scale(BLOCK);
            }
            queued += data.len() as u64 / 2;
            self.push(&data)?;
        }
        Ok(())
    }
}

#[test]
fn changed_tempo_preserves_stereo_pitch_across_blocks() {
    // A 109-frame period puts the next block out of phase at these speeds.
    let signal = |start: u64, count: u64| {
        (start..start + count)
            .flat_map(|n| {
                let v = (n % 109) as i16 * 100;
                [v, -v]
            })
            .collect::<Vec<_>>()
    };
    for speed in [
        Speed::NORMAL.adjust(-3),
        Speed::DOUBLE,
        Speed::TRIPLE.adjust(28),
    ] {
        let mut overlap = Vec::new();
        for i in 0..4 {
            let data = signal(speed.scale(i * BLOCK), 2 * BLOCK);
            assert_eq!(stretch(data, &mut overlap), signal(i * BLOCK, BLOCK));
        }
    }
}

#[test]
fn reverse_keeps_channels() {
    use std::io::Write;
    let mut f = tempfile::tempfile().unwrap();
    for value in 0..10i16 {
        f.write_all(&value.to_le_bytes()).unwrap();
    }
    assert_eq!(read(&mut f, 2, 2, true).unwrap(), [6, 7, 4, 5]);
    assert_eq!(read(&mut f, 1, 2, false).unwrap(), [2, 3, 4, 5]);
}
