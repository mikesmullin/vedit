use crate::media::{Cache, Source};
use anyhow::{ensure, Result};
use std::{
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

fn load(path: &Path) -> Result<Cache> {
    let mut cache = Cache::new(Source::probe(path.to_owned())?)?;
    let start = Instant::now();
    while !cache.done {
        cache.poll()?;
        ensure!(start.elapsed() < Duration::from_secs(60), "Cache timeout");
        thread::sleep(Duration::from_millis(2));
    }
    Ok(cache)
}

#[test]
fn cache_and_splice() -> Result<()> {
    // A frame ramp with silence in the middle second. The output should retain
    // only the two selected pieces, in order, including their corresponding sound.
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("test clip.mp4");
    let output = dir.path().join("cut.mp4");
    let status = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "nullsrc=s=96x64:r=10:d=3,geq=lum='20+N*7':cb=128:cr=128",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=500:duration=3:sample_rate=48000",
            "-af",
            "volume=0:enable='between(t,1,2)'",
            "-c:v",
            "libx264",
            "-g",
            "90",
            "-c:a",
            "aac",
        ])
        .arg(&input)
        .status()?;
    assert!(status.success());
    let mut cache = load(&input)?;
    assert_eq!(cache.len(), 30);
    for n in [28, 4, 21, 0, 13] {
        assert_eq!(cache.time(n), n as u64 * 100000);
        let p = cache.image(n)?.pixels[0];
        assert!((p as i32 - (4 + 7 * n as i32) * 255 / 219).abs() < 6);
    }
    // Preview must splice pictures and PCM at the very same boundaries as export.
    let mut cuts = crate::timeline::Cuts::default();
    for at in [0, 3, 8, 12, 17, 23, 28, 30] {
        cuts.mark(at);
    }
    let preview = crate::preview::Preview::new(&cache, &cuts, false);
    assert_eq!(preview.end_cursor, Some(27));
    assert_eq!(preview.video.duration, 1_500_000);
    assert_eq!(preview.video.position(cache.time(9)), 500_000);
    assert_eq!(preview.video.source(500_000).unwrap().start, cache.time(12));
    let pcm = cache.pcm.as_mut().unwrap();
    let joined = crate::audio::preview_pcm(pcm, &preview.audio, 23990, 24010)?;
    use std::io::{Seek, SeekFrom};
    let mut expected = vec![];
    for sample in [8 * 4800 - 10, 12 * 4800] {
        pcm.seek(SeekFrom::Start(sample * 4))?;
        let mut bytes = [0; 40];
        pcm.read_exact(&mut bytes)?;
        expected.extend(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| i16::from_le_bytes(*pair)),
        );
    }
    assert_eq!(joined, expected);
    assert_eq!(cuts.remove_at(10), Some(8..12));
    let restored = crate::preview::Preview::new(&cache, &cuts, false);
    assert_eq!(restored.video.source(500_000).unwrap().start, cache.time(8));
    let kept = crate::preview::Preview::new(&cache, &cuts, true);
    assert_eq!(kept.video.source(300_000).unwrap().start, cache.time(17));
    let ranges = [3..8, 12..17, 23..28];
    cache.export(&ranges, output.clone())?.join().unwrap()?;
    assert!(cache.export(&ranges, output.clone()).is_err());
    let mut result = load(&output)?;
    assert_eq!(result.len(), 15);
    assert_eq!(result.time(15), 1500000);
    for (n, original) in ranges.into_iter().flatten().enumerate() {
        assert!(result.image(n)?.pixels[0].abs_diff(cache.image(original)?.pixels[0]) < 5);
    }
    let duration = result.duration();
    let wave = result.waveform.as_mut().unwrap();
    let window = crate::timeline::Window {
        start: 0,
        span: duration,
    };
    wave.refresh();
    let start = Instant::now();
    while !wave.poll() {
        ensure!(start.elapsed() < Duration::from_secs(2), "Waveform timeout");
        thread::sleep(Duration::from_millis(1));
    }
    // Sound, silence, sound in the exported clip.
    for width in [984, 2560] {
        let peaks = wave.visible(window, width);
        assert_eq!(peaks.len(), width);
        assert!(peaks[width / 6] > 500 && peaks[width / 2] < 50 && peaks[5 * width / 6] > 500);
    }
    use std::io::Read;
    let mut bytes = vec![];
    result.pcm.as_mut().unwrap().read_to_end(&mut bytes)?;
    for n in [2, 7, 12] {
        let start = n * 4800 * 4;
        let peak = bytes[start..start + 4800 * 4]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs())
            .max()
            .unwrap();
        assert_eq!(peak > 500, n != 7);
    }
    Ok(())
}

#[test]
#[ignore = "set VEDIT_BENCH to an MP4 path"]
fn random_access() -> Result<()> {
    let start = Instant::now();
    let mut cache = load(Path::new(&std::env::var("VEDIT_BENCH")?))?;
    eprintln!("{} frames cached in {:?}", cache.len(), start.elapsed());
    let mut times = vec![];
    for i in 0..1000 {
        let start = Instant::now();
        std::hint::black_box(cache.image((i * 7919) % cache.len())?);
        times.push(start.elapsed());
    }
    times.sort();
    eprintln!(
        "warm frame read + RGB decode: median {:?}, p95 {:?}",
        times[500], times[950]
    );
    Ok(())
}

#[test]
fn silent_variable_rate() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("vfr.mp4");
    let output = dir.path().join("out.mp4");
    let status = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=128x72:rate=10:duration=1",
            "-vf",
            "select='not(eq(n,3)+eq(n,7))'",
            "-fps_mode",
            "vfr",
            "-c:v",
            "libx264",
        ])
        .arg(&input)
        .status()?;
    assert!(status.success());
    let cache = load(&input)?;
    assert!(cache.pcm.is_none());
    assert!(cache.waveform.is_none());
    assert_eq!(cache.len(), 8);
    assert_eq!(cache.time(3), 400000);
    // The missing frame at 300 ms extends frame 2 until 400 ms.
    let window = crate::timeline::Window {
        start: 200_000,
        span: 500_000,
    };
    let track = crate::ui::Timeline::hit((1024, 752), window, false, 266, 650).unwrap();
    assert_eq!(cache.at(track.time(266)), 2);
    assert_eq!(cache.at(track.time(512)), 3);
    cache
        .export(&[1..4, 5..8], output.clone())?
        .join()
        .unwrap()?;
    let result = load(&output)?;
    assert_eq!(result.len(), 6);
    assert_eq!(
        (0..6).map(|n| result.time(n)).collect::<Vec<_>>(),
        [0, 100000, 300000, 400000, 600000, 700000]
    );
    Ok(())
}

#[test]
fn export_many_cuts() -> Result<()> {
    // The old linear select and timestamp expressions failed to parse at
    // 128 retained ranges. Keep two frames of every three across 170 splices.
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("many.mp4");
    let output = dir.path().join("edited.mp4");
    let status = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "nullsrc=s=64x48:r=30:d=17,geq=lum='30+90*mod(N,3)':cb=128:cr=128",
            "-f",
            "lavfi",
            "-i",
            "sine=sample_rate=48000:duration=17",
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
        ])
        .arg(&input)
        .status()?;
    assert!(status.success());
    let cache = load(&input)?;
    let mut cuts = crate::timeline::Cuts::default();
    for i in 0..170 {
        cuts.mark(i * 3);
        cuts.mark(i * 3 + 1);
    }
    let ranges = cuts.output(cache.len(), false);
    assert_eq!(ranges.len(), 170);
    cache.export(&ranges, output.clone())?.join().unwrap()?;
    let mut result = load(&output)?;
    assert_eq!(result.len(), 340);
    for n in 0..result.len() {
        let expected = (n as u64 * 1_000_000 + 15) / 30;
        assert!(result.time(n).abs_diff(expected) < 200, "frame {n}");
        let red = result.image(n)?.pixels[0];
        assert!(if n % 2 == 0 {
            (90..150).contains(&red)
        } else {
            red > 180
        });
    }
    let audio_frames = result.pcm.as_ref().unwrap().metadata()?.len() / 4;
    assert!(audio_frames.abs_diff(340 * 1600) <= 1024);
    Ok(())
}
