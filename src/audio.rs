use crate::media::{sample, Cache, RATE};
use crate::preview::Splices;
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
    pub fn play(&mut self, cache: &mut Cache, map: &Splices, time: u64) -> Result<()> {
        let now = sample(time);
        if !self.connected() {
            return Ok(());
        }
        let queued = match &self.device {
            #[cfg(target_os = "linux")]
            Output::Mixer(m) => m.frames(),
            Output::Sdl(d) => d.size() as u64 / 4,
        };
        if self.next.saturating_sub(queued).abs_diff(now) > RATE / 40 || queued == 0 {
            self.stop();
            self.next = now;
        }
        let end = (now + RATE / 20).min(map.duration);
        if end > self.next && queued < RATE / 40 {
            if let Some(file) = &mut cache.pcm {
                let data = preview_pcm(file, map, self.next, end)?;
                self.next += data.len() as u64 / 2;
                self.push(&data)?;
            }
        }
        Ok(())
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
