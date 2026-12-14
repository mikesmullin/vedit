//! Shared Linux desktop playback. All server operations, including connecting
//! and reconnecting, live outside SDL's event loop.
use libpulse_binding::{
    def::BufferAttr,
    sample::{Format, Spec},
    stream::Direction,
};
use libpulse_simple_binding::Simple;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

#[derive(Default)]
struct Queue {
    samples: VecDeque<i16>,
    connected: bool,
    closed: bool,
}

pub struct Mixer {
    queue: Arc<Mutex<Queue>>,
}

impl Mixer {
    pub fn new() -> Self {
        let queue = Arc::new(Mutex::new(Queue::default()));
        let shared = Arc::clone(&queue);
        thread::spawn(move || {
            while !shared.lock().unwrap().closed {
                if let Err(err) = stream(&shared) {
                    let mut state = shared.lock().unwrap();
                    state.connected = false;
                    state.samples.clear();
                    drop(state);
                    eprintln!("System audio unavailable ({err:?}), retrying");
                    thread::sleep(Duration::from_secs(3));
                }
            }
        });
        Self { queue }
    }

    pub fn connected(&self) -> bool {
        self.queue.lock().unwrap().connected
    }
    pub fn clear(&self) {
        self.queue.lock().unwrap().samples.clear();
    }
    pub fn frames(&self) -> u64 {
        self.queue.lock().unwrap().samples.len() as u64 / 2
    }
    pub fn push(&self, data: &[i16]) {
        let mut queue = self.queue.lock().unwrap();
        if queue.connected {
            queue.samples.extend(data);
        }
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        self.queue.lock().unwrap().closed = true;
        // Never wait on a stalled server during editor shutdown.
    }
}

fn stream(queue: &Mutex<Queue>) -> Result<(), libpulse_binding::error::PAErr> {
    let spec = Spec {
        format: Format::S16NE,
        channels: 2,
        rate: crate::media::RATE as u32,
    };
    const BYTES: usize = 960; // 5 ms of stereo PCM
    let attr = BufferAttr {
        maxlength: u32::MAX,
        tlength: 3 * BYTES as u32,
        prebuf: 1,
        minreq: BYTES as u32,
        fragsize: u32::MAX,
    };
    let stream = Simple::new(
        None,
        "VEdit",
        Direction::Playback,
        None,
        "Preview",
        &spec,
        None,
        Some(&attr),
    )?;
    queue.lock().unwrap().connected = true;
    // Keep the server clock running between jogs. An isolated frame can be
    // shorter than the mixer startup buffer, especially at 60 fps or higher.
    // The blocking write paces this worker without holding the editor lock.
    loop {
        let mut buffer = [0u8; BYTES];
        {
            let mut state = queue.lock().unwrap();
            if state.closed {
                return Ok(());
            }
            fill_packet(&mut state.samples, &mut buffer);
        }
        stream.write(&buffer)?;
    }
}

fn fill_packet(samples: &mut VecDeque<i16>, buffer: &mut [u8]) {
    for bytes in buffer.as_chunks_mut::<2>().0 {
        *bytes = samples.pop_front().unwrap_or_default().to_ne_bytes();
    }
}

#[test]
fn paused_stream_carries_short_jogs_between_silent_packets() {
    let mut samples = VecDeque::new();
    let mut packet = [255; 8];
    fill_packet(&mut samples, &mut packet);
    assert_eq!(packet, [0; 8]);
    samples.extend([12, -45, 3, 4, 56, -78]);
    fill_packet(&mut samples, &mut packet);
    assert_eq!(
        packet
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(i16::from_ne_bytes)
            .collect::<Vec<_>>(),
        [12, -45, 3, 4]
    );
    fill_packet(&mut samples, &mut packet);
    assert_eq!(packet[..2], 56i16.to_ne_bytes());
    assert_eq!(packet[2..4], (-78i16).to_ne_bytes());
    assert_eq!(packet[4..], [0; 4]);
    fill_packet(&mut samples, &mut packet);
    assert_eq!(packet, [0; 8]);
}
