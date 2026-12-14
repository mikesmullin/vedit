use crate::waveform::Waveform;
use anyhow::{ensure, Context, Result};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
};
use tempfile::{NamedTempFile, TempDir};

pub const RATE: u64 = 48000;
pub fn sample(us: u64) -> u64 {
    (us * RATE + 500000) / 1000000
}

#[derive(Clone)]
pub struct Source {
    pub path: PathBuf,
    pub audio: bool,
    pub duration: u64,
    start: f64,
}

impl Source {
    pub fn probe(path: PathBuf) -> Result<Self> {
        let path = path.canonicalize().context("Opening input")?;
        let info = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,start_time,duration:format=duration",
                "-of",
                "json",
            ])
            .arg(&path)
            .output()
            .context("Running ffprobe")?;
        ensure!(
            info.status.success(),
            "{}",
            String::from_utf8_lossy(&info.stderr)
        );
        let json: serde_json::Value = serde_json::from_slice(&info.stdout)?;
        let streams = json["streams"].as_array().context("No streams")?;
        let video = streams
            .iter()
            .find(|s| s["codec_type"] == "video")
            .context("No video stream")?;
        let audio = streams.iter().any(|s| s["codec_type"] == "audio");
        let duration = video["duration"]
            .as_str()
            .or(json["format"]["duration"].as_str())
            .unwrap_or("0")
            .parse::<f64>()?;
        let start = video["start_time"].as_str().unwrap_or("0").parse()?;
        Ok(Self {
            path,
            audio,
            duration: (duration * 1e6) as u64,
            start,
        })
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-nostdin", "-v", "error", "-xerror", "-copyts", "-threads", "6", "-i",
        ])
        .arg(&self.path);
        cmd
    }

    fn audio_filter(&self) -> String {
        format!(
            "asetpts=PTS-({})/TB,aresample={RATE}:async=1:first_pts=0",
            self.start
        )
    }
}

struct Frame {
    offset: u64,
    len: usize,
    pts: u64,
    duration: u64,
}

pub struct Cache {
    pub source: Source,
    frames: Vec<Frame>,
    rx: Receiver<Result<Frame>>,
    child: Child,
    pub done: bool,
    video: File,
    pub pcm: Option<File>,
    pub waveform: Option<Waveform>,
    _dir: TempDir,
}

impl Drop for Cache {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Cache {
    pub fn new(source: Source) -> Result<Self> {
        // /tmp is often RAM-backed. Prefer the user's disk cache for large clips.
        let root = std::env::var_os("VEDIT_CACHE_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from))
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
            .unwrap_or_else(std::env::temp_dir);
        std::fs::create_dir_all(&root)?;
        let dir = tempfile::Builder::new().prefix("vedit-").tempdir_in(root)?;
        let mut cmd = source.command();
        // Both tee outputs receive the same encoded packets. Framecrc provides
        // exact byte lengths and presentation times without scanning JPEGs.
        let scale = "setpts=PTS-STARTPTS,scale=w='min(854,iw)':h='min(480,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2:flags=fast_bilinear";
        cmd.current_dir(dir.path()).args([
            "-y",
            "-map",
            "0:v:0",
            "-vf",
            scale,
            "-c:v",
            "mjpeg",
            "-pix_fmt",
            "yuvj420p",
            "-threads",
            "4",
            "-q:v",
            "4",
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "1:1000000",
            "-f",
            "tee",
            "[f=mjpeg:flush_packets=1]video|[f=framecrc:flush_packets=1]pipe:1",
        ]);
        let pcm = if source.audio {
            cmd.args([
                "-map",
                "0:a:0",
                "-af",
                &source.audio_filter(),
                "-ac",
                "2",
                "-f",
                "s16le",
                "-flush_packets",
                "1",
                "audio",
            ]);
            Some(File::create_new(dir.path().join("audio"))?)
        } else {
            None
        };
        let waveform = if source.audio {
            Some(Waveform::new(File::open(dir.path().join("audio"))?))
        } else {
            None
        };
        let video = File::create_new(dir.path().join("video"))?;
        let mut child = cmd
            .stdout(Stdio::piped())
            .spawn()
            .context("Starting FFmpeg preview")?;
        let pipe = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut offset = 0;
            for line in BufReader::new(pipe).lines() {
                if matches!(&line, Ok(s) if s.starts_with('#')) {
                    continue;
                }
                let result = (|| -> Result<Frame> {
                    let line = line?;
                    let fields: Vec<_> = line.split(',').map(str::trim).collect();
                    ensure!(fields.len() >= 5, "Unexpected frame metadata: {line}");
                    let frame = Frame {
                        offset,
                        pts: fields[2].parse()?,
                        duration: fields[3].parse()?,
                        len: fields[4].parse()?,
                    };
                    offset += frame.len as u64;
                    Ok(frame)
                })();
                if tx.send(result).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            source,
            frames: vec![],
            rx,
            child,
            done: false,
            video,
            pcm,
            waveform,
            _dir: dir,
        })
    }

    pub fn poll(&mut self) -> Result<()> {
        if self.done {
            return Ok(());
        }
        loop {
            match self.rx.try_recv() {
                Ok(frame) => self.frames.push(frame?),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => {
                    ensure!(
                        self.child.wait()?.success() && !self.frames.is_empty(),
                        "Preview failed. Check FFmpeg output and free disk space."
                    );
                    self.done = true;
                    break;
                }
            }
        }
        Ok(())
    }
    pub fn duration(&self) -> u64 {
        let loaded = self.time(self.len());
        if self.done {
            loaded
        } else {
            loaded.max(self.source.duration)
        }
        .max(1)
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }
    pub fn limit(&self) -> usize {
        if self.done {
            self.len()
        } else {
            self.len().saturating_sub(1)
        }
    }
    pub fn time(&self, index: usize) -> u64 {
        if let Some(f) = self.frames.get(index) {
            return f.pts;
        }
        self.frames.last().map_or(0, |f| f.pts + f.duration.max(1))
    }
    pub fn at(&self, time: u64) -> usize {
        if time >= self.time(self.len()) {
            return self.limit();
        }
        self.frames
            .partition_point(|f| f.pts <= time)
            .saturating_sub(1)
    }
    pub fn image(&mut self, index: usize) -> Result<turbojpeg::Image<Vec<u8>>> {
        let f = &self.frames[index];
        let mut data = vec![0; f.len];
        self.video.seek(SeekFrom::Start(f.offset))?;
        self.video.read_exact(&mut data)?;
        Ok(turbojpeg::decompress(&data, turbojpeg::PixelFormat::RGB)?)
    }
}

// FFmpeg limits expression nesting. A linear sum of hundreds of terms
// overflows its parser. Branch on sorted interval starts instead, keeping
// both parse depth and the number of comparisons per frame logarithmic.
fn lookup(variable: &str, entries: &[(usize, String)]) -> String {
    if entries.len() == 1 {
        return entries[0].1.clone();
    }
    let (left, right) = entries.split_at(entries.len() / 2);
    format!(
        "if(lt({variable},{}),{},{})",
        right[0].0,
        lookup(variable, left),
        lookup(variable, right)
    )
}

impl Source {
    fn export_graph(&self, ranges: &[Range<usize>], time: impl Fn(usize) -> u64) -> String {
        let mut select = vec![];
        let mut shift = vec![];
        let mut audio = String::new();
        let mut written = 0;
        let mut previous = 0;
        let mut removed = 0;
        if self.audio {
            audio = format!(
                ";[0:a:0]{},apad,asplit={}",
                self.audio_filter(),
                ranges.len()
            );
            for i in 0..ranges.len() {
                audio += &format!("[s{i}]");
            }
        }
        for (i, r) in ranges.iter().enumerate() {
            let (a, b) = (time(r.start), time(r.end));
            select.push((r.start, format!("between(n,{},{})", r.start, r.end - 1)));
            removed += a - previous;
            shift.push((written, removed.to_string()));
            previous = b;
            written += r.len();
            if self.audio {
                audio += &format!(
                    ";[s{i}]atrim=start_sample={}:end_sample={},asetpts=PTS-STARTPTS[a{i}]",
                    sample(a),
                    sample(b)
                );
            }
        }
        if self.audio {
            audio.push(';');
            for i in 0..ranges.len() {
                audio += &format!("[a{i}]");
            }
            audio += &format!("concat=n={}:v=0:a=1[a]", ranges.len());
        }
        format!(
            "[0:v:0]settb=AVTB,setpts=PTS-STARTPTS,select='{}',setpts='PTS-({})'[v]{audio}",
            lookup("n", &select),
            lookup("N", &shift)
        )
    }
}

impl Cache {
    // Frame numbers select the exact pictures. Shift their original timestamps
    // by the accumulated gaps, retaining variable spacing within each section.
    pub fn export(
        &self,
        ranges: &[Range<usize>],
        output: PathBuf,
    ) -> Result<thread::JoinHandle<Result<()>>> {
        ensure!(self.done && !ranges.is_empty(), "Nothing to export");
        ensure!(!output.try_exists()?, "Output already exists");
        let graph = self.source.export_graph(ranges, |i| self.time(i));
        let source = self.source.clone();
        Ok(thread::spawn(move || {
            let file = NamedTempFile::new_in(output.parent().unwrap_or(Path::new(".")))?;
            // A file also avoids the per-argument OS limit for large edits.
            let mut script = NamedTempFile::new()?;
            script.write_all(graph.as_bytes())?;
            let mut cmd = source.command();
            cmd.arg("-/filter_complex").arg(script.path()).args([
                "-map",
                "[v]",
                "-fps_mode",
                "passthrough",
                "-enc_time_base",
                "1:1000000",
                "-c:v",
                "libx264",
                "-threads",
                "8",
                "-crf",
                "18",
                "-preset",
                "fast",
            ]);
            if source.audio {
                cmd.args(["-map", "[a]", "-c:a", "aac", "-b:a", "192k"]);
            }
            let status = cmd
                .args(["-movflags", "+faststart", "-f", "mp4", "-y"])
                .arg(file.path())
                .status()?;
            ensure!(status.success(), "FFmpeg export failed");
            file.persist_noclobber(&output)?;
            eprintln!("Saved {}", output.display());
            Ok(())
        }))
    }
}
