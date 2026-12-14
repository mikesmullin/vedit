mod audio;
mod media;
#[cfg(test)]
mod media_tests;
mod midi;
#[cfg(target_os = "linux")]
mod mixer;
mod preview;
mod session;
mod timeline;
mod ui;
mod waveform;

use anyhow::Context;
use anyhow::{anyhow, ensure, Result};
use audio::Sound;
use media::{Cache, Source};
use sdl2::{
    event::Event,
    keyboard::{Keycode as K, Mod},
    pixels::PixelFormatEnum,
};
use session::Session;
use std::{
    env,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use timeline::Cuts;

#[derive(Debug, PartialEq)]
enum Action {
    Jog(i32),
    Zoom(i32),
    Mark,
    Play,
    Undo,
    Remove,
    Cancel,
    Save,
    Export,
    Quit,
}

fn wheel_action(steps: i32, mods: Mod, frames: i32) -> Action {
    let delta = steps.saturating_mul(frames);
    if mods.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD) {
        Action::Zoom(delta)
    } else {
        Action::Jog(delta)
    }
}

fn key(k: K, mods: Mod, repeat: bool) -> Option<Action> {
    let step = if mods.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD) {
        10
    } else {
        1
    };
    Some(match k {
        K::Left | K::H => Action::Jog(-step),
        K::Right | K::L => Action::Jog(step),
        _ if repeat => return None,
        K::Num0 => Action::Zoom(i32::MIN),
        K::Home => Action::Jog(i32::MIN),
        K::End => Action::Jog(i32::MAX),
        K::Space => Action::Mark,
        K::P | K::Return => Action::Play,
        K::R => Action::Remove,
        K::U | K::Backspace => Action::Undo,
        K::Escape => Action::Cancel,
        K::S => Action::Save,
        K::E => Action::Export,
        K::Q => Action::Quit,
        _ => return None,
    })
}

fn available_output(path: &Path) -> Result<PathBuf> {
    let mut output = path.with_extension("edited.mp4");
    let mut number = 2;
    while output.try_exists()? {
        output = path.with_extension(format!("edited-{number}.mp4"));
        number += 1;
    }
    Ok(output)
}

const USAGE: &str = "Usage: vedit input.mp4 [--keep] [--invert] [-o output.mp4]
    [--left-step 10] [--right-step 1] [--mouse-step 100]  (frames per tick)";

fn step(value: Option<std::ffi::OsString>) -> Result<i32> {
    let n = value
        .and_then(|v| v.to_str()?.parse::<i32>().ok())
        .ok_or_else(|| anyhow!(USAGE))?;
    ensure!(n > 0, "Wheel steps must be positive whole numbers");
    Ok(n)
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let Some(first) = args.next() else {
        anyhow::bail!(USAGE)
    };
    if first == "--help" || first == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    let path = PathBuf::from(first);
    let mut midi_steps = midi::Steps::default();
    let mut mouse_step = 100;
    let mut explicit = None;
    let (mut keep, mut invert) = (false, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--left-step") => midi_steps.left = step(args.next())?,
            Some("--right-step") => midi_steps.right = step(args.next())?,
            Some("--mouse-step") => mouse_step = step(args.next())?,
            Some("--keep") => keep = true,
            Some("--invert") => invert = true,
            Some("-o") => {
                explicit = Some(PathBuf::from(args.next().ok_or_else(|| anyhow!(USAGE))?))
            }
            _ => anyhow::bail!(USAGE),
        }
    }
    let mut output = match &explicit {
        Some(p) => p.clone(),
        None => available_output(&path)?,
    };
    let source = Source::probe(path.clone())?;

    ensure!(
        !output.try_exists()?,
        "{} already exists. Choose another path with -o.",
        output.display()
    );
    let session_path = session::path_for(&source.path);
    let source_bytes = source.path.metadata()?.len();
    let mut resume = Session::read(&session_path, source_bytes)
        .with_context(|| format!("Loading {}", session_path.display()))?;
    let mut cache = Cache::new(source)?;
    let sdl = sdl2::init().map_err(anyhow::Error::msg)?;
    let video = sdl.video().map_err(anyhow::Error::msg)?;
    let title = format!("VEdit | {}", cache.source.path.display());
    let window = video
        .window(&title, 1024, ui::HEIGHT)
        .position_centered()
        .resizable()
        .build()?;
    let mut canvas = window.into_canvas().build()?;
    canvas.set_logical_size(1024, ui::HEIGHT)?;
    let creator = canvas.texture_creator();
    let mut texture = None;
    let mut displayed = None;
    let mut events = sdl.event_pump().map_err(anyhow::Error::msg)?;
    let mut audio = if cache.source.audio {
        Sound::new(&sdl)
            .map_err(|e| eprintln!("Audio disabled: {e}"))
            .ok()
    } else {
        None
    };
    let (tx, rx) = mpsc::channel();
    let mut decks = midi::Decks::new(midi_steps);
    let midi = midi::connect(tx)
        .map_err(|e| eprintln!("{e}. Using keyboard."))
        .ok();
    let mut audible = false;
    let mut cuts = Cuts::default();
    let mut at = 0usize;
    let mut preview = preview::Preview::default();
    let mut finished = false;
    let mut playing: Option<(Instant, u64)> = None;
    let mut export: Option<thread::JoinHandle<Result<()>>> = None;
    let mut status = if let Some(session) = &resume {
        format!(
            "Loading session through frame {}...",
            session.required_frame()
        )
    } else {
        format!("Output  {}", output.display())
    };
    let mut dirty = true;
    let mut updated = Instant::now();
    let mut zoom = timeline::Zoom::default();
    let mut next_wave = Instant::now();
    let mut jog = None;
    let mut last_grain = None::<Instant>;
    loop {
        let connected = audio.as_ref().is_some_and(Sound::connected);
        dirty |= audible != connected;
        audible = connected;
        let was_done = cache.done;
        let old_len = cache.len();
        cache.poll()?;
        // Do not map restored ranges to timestamps until their frames exist.
        let ready = resume
            .as_ref()
            .is_some_and(|s| cache.len() > 0 && s.required_frame() <= cache.limit());
        if ready {
            let (saved, cursor, saved_keep) = resume.take().unwrap().restore();
            cuts = saved;
            at = cursor;
            keep |= saved_keep;
            status = format!("Restored {} cuts at F {at}.", cuts.marks.len());
            dirty = true;
        } else if cache.done && resume.is_some() {
            anyhow::bail!("Frame outside source in {}", session_path.display());
        }
        if ready || cache.len() != old_len {
            preview = preview::Preview::new(&cache, &cuts, keep);
        }
        dirty |= was_done != cache.done
            || (!cache.done && updated.elapsed() > Duration::from_millis(100));
        if export.as_ref().is_some_and(|t| t.is_finished()) {
            status = match export.take().unwrap().join().unwrap() {
                Ok(()) => {
                    let message = format!("Saved  {}", output.display());
                    if explicit.is_none() {
                        output = available_output(&path)?;
                    }
                    message
                }
                Err(e) => {
                    eprintln!("{e:#}");
                    format!("Export failed  {e}")
                }
            };
            dirty = true;
        }
        if let Some((start, base)) = playing {
            let position = base + start.elapsed().as_micros() as u64;
            if let Some(source) = preview.video.source(position) {
                at = cache.at(source.start);
            } else if cache.done || (keep && !cuts.marks.is_empty()) {
                // Freeze on the last retained picture, even for a cut at EOF.
                at = preview.end_cursor.unwrap_or(at);
                finished = true;
                playing = None;
                if let Some(a) = &mut audio {
                    a.stop();
                }
                dirty = true;
            } else {
                playing = Some((Instant::now(), preview.video.duration));
            }
        }
        // Pump keyboard state before interpreting queued MIDI ticks.
        events.pump_events();
        let mods = sdl.keyboard().mod_state();
        let mut actions: Vec<_> = rx
            .try_iter()
            .filter_map(|bytes| decks.parse(&bytes, invert, mods))
            .collect();
        for event in events.poll_iter() {
            match event {
                Event::Quit { .. } => actions.push(Action::Quit),
                Event::Window { .. } => dirty = true,
                Event::MouseWheel { y, direction, .. } if y != 0 => {
                    let steps = if direction == sdl2::mouse::MouseWheelDirection::Flipped {
                        -y
                    } else {
                        y
                    };
                    let mods = sdl.keyboard().mod_state();
                    actions.push(wheel_action(steps, mods, mouse_step));
                }
                Event::KeyDown {
                    keycode: Some(k),
                    keymod,
                    repeat,
                    ..
                } => {
                    if let Some(action) = key(k, keymod, repeat) {
                        actions.push(action);
                    }
                }
                _ => {}
            }
        }
        // Apply every tick and mark in order, then render only the final target.
        let previous_window = zoom.window;
        let mut edited = false;
        let mut starting = false;
        for action in actions {
            dirty = true;
            if resume.is_some() && action != Action::Quit {
                continue;
            }
            match action {
                Action::Quit => {
                    if export.is_none() {
                        return Ok(());
                    }
                    status = "Export in progress. Wait for completion before quitting.".into();
                }
                Action::Zoom(steps) => zoom.update(steps, cache.time(at), cache.duration()),
                Action::Jog(delta) => {
                    finished = false;
                    let old = at;
                    at = at.saturating_add_signed(delta as isize).min(cache.limit());
                    if old != at {
                        jog = Some(at < old);
                    }
                }
                Action::Play if cache.len() > 0 => {
                    jog = None;
                    if let Some(a) = &mut audio {
                        a.stop();
                    }
                    if playing.take().is_none() {
                        if finished || at == cache.len() {
                            at = 0;
                        }
                        finished = false;
                        starting = true;
                        playing = Some((Instant::now(), 0));
                    }
                }
                Action::Mark if cache.len() > 0 => {
                    cuts.mark(at);
                    status = if let Some(start) = cuts.pending {
                        format!("Start set at F {start}. Jog, then press Space to finish.")
                    } else {
                        edited = true;
                        "Range marked.".into()
                    };
                }
                Action::Remove => {
                    status = if let Some(range) = cuts.remove_at(at) {
                        edited = true;
                        format!("Removed mark from F {} to F {}.", range.start, range.end)
                    } else {
                        format!("No completed mark at F {at}.")
                    };
                }
                Action::Undo => {
                    edited |= cuts.undo();
                    status = "".into();
                }
                Action::Cancel => {
                    cuts.pending = None;
                    status = "".into();
                }
                Action::Save => {
                    status = match Session::save(&session_path, source_bytes, &cuts, at, keep) {
                        Ok(()) => {
                            eprintln!("Saved session {}", session_path.display());
                            format!(
                                "Saved {} cuts to {}",
                                cuts.marks.len(),
                                session_path.file_name().unwrap().to_string_lossy()
                            )
                        }
                        Err(e) => {
                            eprintln!("Session save failed: {e:#}");
                            format!("Session save failed: {e}")
                        }
                    };
                }
                Action::Export => {
                    let ranges = cuts.output(cache.len(), keep);
                    status = if export.is_some() {
                        "Export in progress".into()
                    } else if !cache.done {
                        "Wait for the preview cache to finish, then press E.".into()
                    } else if cuts.pending.is_some() {
                        "Finish or cancel the open range.".into()
                    } else if cuts.marks.is_empty() {
                        "Mark a range first.".into()
                    } else if ranges.is_empty() {
                        "The cuts remove the whole video.".into()
                    } else {
                        match cache.export(&ranges, output.clone()) {
                            Ok(job) => {
                                export = Some(job);
                                "Exporting...".into()
                            }
                            Err(e) => e.to_string(),
                        }
                    };
                }
                _ => {}
            }
        }
        if edited {
            preview = preview::Preview::new(&cache, &cuts, keep);
            finished = false;
        }
        // Rebase the edited clock once per input batch. Paused jogging
        // continues to use the full source, including marked sections.
        if playing.is_some() && (jog.take().is_some() || edited || starting) {
            if let Some(a) = &mut audio {
                a.stop();
            }
            let mut position = preview.video.position(cache.time(at));
            if starting && position == preview.video.duration {
                position = 0;
            }
            if let Some(source) = preview.video.source(position) {
                at = cache.at(source.start);
                playing = Some((Instant::now(), position));
            } else {
                playing = None;
                if let Some(end) = preview.end_cursor {
                    at = end;
                    finished = true;
                } else {
                    status = "Nothing to preview. All frames are marked for removal.".into();
                }
            }
        }
        if let (Some((start, base)), Some(a)) = (playing, &mut audio) {
            a.play(
                &mut cache,
                &preview.audio,
                base + start.elapsed().as_micros() as u64,
            )?;
        }
        zoom.update(0, cache.time(at), cache.duration());
        let window = zoom.window;
        let changed = previous_window != window;
        dirty |= changed;
        if let Some(wave) = &mut cache.waveform {
            if !was_done && (cache.done || Instant::now() >= next_wave) {
                wave.refresh();
                next_wave = Instant::now() + Duration::from_millis(100);
            }
            dirty |= wave.poll();
        }
        // At high wheel speeds give the audio device time to play each
        // snippet. Keep only the latest target between snippets.
        if last_grain.is_none_or(|t| t.elapsed() >= Duration::from_millis(12)) {
            if let (Some(reverse), Some(a)) = (jog.take(), &mut audio) {
                a.jog(&mut cache, at, reverse)?;
                last_grain = Some(Instant::now());
            }
        }
        if cache.len() > 0 {
            let index = at.min(cache.len() - 1);
            if displayed != Some(index) {
                let img = cache.image(index)?;
                if texture.is_none() {
                    texture = Some(creator.create_texture_streaming(
                        PixelFormatEnum::RGB24,
                        img.width as u32,
                        img.height as u32,
                    )?);
                }
                texture
                    .as_mut()
                    .unwrap()
                    .update(None, &img.pixels, img.pitch)?;
                displayed = Some(index);
                dirty = true;
            }
        }
        if dirty {
            ui::View {
                window,
                at,
                playing: playing.is_some(),
                finished,
                keep,
                cuts: &cuts,
                status: if export.is_some() {
                    "Exporting..."
                } else {
                    &status
                },
                midi: midi.is_some(),
                audio: audible,
            }
            .draw(&mut canvas, texture.as_ref(), &cache)
            .map_err(anyhow::Error::msg)?;
            updated = Instant::now();
            dirty = false;
        }
        thread::sleep(Duration::from_millis(2));
    }
}
