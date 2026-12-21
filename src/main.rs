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
use preview::{Clock, Speed};
use sdl2::{
    event::{Event, WindowEvent},
    keyboard::{Keycode as K, Mod},
    mouse::MouseButton,
    pixels::PixelFormatEnum,
};
use session::Session;
use std::{
    env,
    ops::Range,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use timeline::Cuts;

#[derive(Debug, PartialEq)]
enum Action {
    Jog(i32),
    Step(i32),
    Jump(usize),
    Press(i32, i32),
    Drag(i32),
    Release(i32),
    CancelDrag,
    SetSpeed(Speed),
    AdjustSpeed(i8),
    Zoom(i32),
    Space,
    Mark,
    Play,
    Undo,
    Remove,
    Cancel,
    Save,
    Export,
    Quit,
}

struct Drag {
    timeline: ui::Timeline,
    origin: i32,
    start: usize,
    brushing: bool,
}

impl Drag {
    fn scrub(&mut self, x: i32) -> Option<u64> {
        // Ignore small hand movements on a click. Once a drag starts, follow
        // every pixel, including a return to the original position.
        self.brushing |= x.abs_diff(self.origin) >= 3;
        self.brushing.then(|| self.timeline.time(x))
    }

    fn selection(&self, at: usize) -> Option<Range<usize>> {
        (self.brushing && self.start != at).then(|| self.start.min(at)..self.start.max(at))
    }
}

#[test]
fn click_jitter_and_drag_reversal() {
    let window = timeline::Window {
        start: 1_000_000,
        span: 4_000_000,
    };
    let timeline = ui::Timeline::hit((1024, 752), window, true, 512, 650).unwrap();
    let mut drag = Drag {
        timeline,
        origin: 512,
        start: 90,
        brushing: false,
    };
    assert_eq!(drag.scrub(513), None);
    assert_eq!(drag.selection(91), None);
    assert_eq!(drag.scrub(758), Some(4_000_000));
    assert_eq!(drag.selection(120), Some(90..120));
    assert_eq!(drag.scrub(512), Some(3_000_000));
    assert_eq!(drag.selection(90), None);
    assert_eq!(drag.scrub(266), Some(2_000_000));
    assert_eq!(drag.selection(60), Some(60..90));
}

fn wheel_action(steps: i32, mods: Mod, frames: i32) -> Action {
    let delta = steps.saturating_mul(frames);
    if mods.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD) {
        Action::Zoom(delta)
    } else {
        Action::Jog(delta)
    }
}

fn jump_frame(frame_count: usize, digit: usize) -> usize {
    // Numpad 9 lands on the final picture, before End's exclusive boundary.
    (frame_count * digit / 9).min(frame_count.saturating_sub(1))
}

fn key(k: K, mods: Mod, repeat: bool) -> Option<Action> {
    let ctrl = mods.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD);
    let step = if mods.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD) {
        10
    } else {
        1
    };
    Some(match k {
        K::Left | K::H => Action::Jog(-step),
        K::Right | K::L => Action::Jog(step),
        K::Comma => Action::Step(-1),
        K::Period => Action::Step(1),
        K::Minus | K::KpMinus if ctrl => Action::AdjustSpeed(-1),
        K::Equals | K::Plus | K::KpPlus if ctrl => Action::AdjustSpeed(1),
        _ if repeat => return None,
        K::Num0 => Action::Zoom(i32::MIN),
        K::Num1 => Action::SetSpeed(Speed::NORMAL),
        K::Num2 => Action::SetSpeed(Speed::DOUBLE),
        K::Num3 => Action::SetSpeed(Speed::TRIPLE),
        K::Num4 => Action::SetSpeed(Speed::QUADRUPLE),
        K::Kp0 => Action::Jump(0),
        K::Kp1 => Action::Jump(1),
        K::Kp2 => Action::Jump(2),
        K::Kp3 => Action::Jump(3),
        K::Kp4 => Action::Jump(4),
        K::Kp5 => Action::Jump(5),
        K::Kp6 => Action::Jump(6),
        K::Kp7 => Action::Jump(7),
        K::Kp8 => Action::Jump(8),
        K::Kp9 => Action::Jump(9),
        K::Home => Action::Jog(i32::MIN),
        K::End => Action::Jog(i32::MAX),
        K::Space => Action::Space,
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

#[test]
fn numpad_jumps_by_ninths() {
    for (k, frame) in [
        (K::Kp0, 0),
        (K::Kp1, 11),
        (K::Kp2, 22),
        (K::Kp3, 33),
        (K::Kp4, 44),
        (K::Kp5, 56),
        (K::Kp6, 67),
        (K::Kp7, 78),
        (K::Kp8, 89),
        (K::Kp9, 100),
    ] {
        let Some(Action::Jump(digit)) = key(k, Mod::NUMMOD, false) else {
            panic!("Expected a jump for {k:?}");
        };
        assert_eq!(jump_frame(101, digit), frame);
        assert_eq!(jump_frame(1, digit), 0);
        assert_eq!(jump_frame(0, digit), 0);
        assert_eq!(key(k, Mod::NOMOD, true), None);
    }
}

#[test]
fn preview_shortcuts() {
    for (k, rate) in [
        (K::Num1, Speed::NORMAL),
        (K::Num2, Speed::DOUBLE),
        (K::Num3, Speed::TRIPLE),
        (K::Num4, Speed::QUADRUPLE),
    ] {
        assert_eq!(key(k, Mod::NOMOD, false), Some(Action::SetSpeed(rate)));
    }
    assert_eq!(Speed::QUADRUPLE.factor(), 4.0);
    for k in [K::Plus, K::Equals, K::KpPlus] {
        assert_eq!(key(k, Mod::NOMOD, false), None);
        assert_eq!(
            key(k, Mod::LCTRLMOD | Mod::LSHIFTMOD, false),
            Some(Action::AdjustSpeed(1))
        );
    }
    for k in [K::Minus, K::KpMinus] {
        assert_eq!(key(k, Mod::NOMOD, false), None);
        assert_eq!(key(k, Mod::RCTRLMOD, true), Some(Action::AdjustSpeed(-1)));
    }
    assert_eq!(key(K::Comma, Mod::NOMOD, false), Some(Action::Step(-1)));
    assert_eq!(key(K::Period, Mod::LSHIFTMOD, true), Some(Action::Step(1)));
    assert_eq!(
        key(K::Num0, Mod::NOMOD, false),
        Some(Action::Zoom(i32::MIN))
    );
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
        .window(&title, ui::WIDTH, ui::HEIGHT)
        .position_centered()
        .resizable()
        .build()?;
    let mut canvas = window.into_canvas().build()?;
    let creator = canvas.texture_creator();
    let mut panel = ui::Panel::new(&creator);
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
    let mut playing: Option<Clock> = None;
    let mut speed = Speed::NORMAL;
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
    let mut drag: Option<Drag> = None;
    let mut selection: Option<Range<usize>> = None;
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
        let now = Instant::now();
        if let Some(clock) = playing {
            let position = clock.position(now);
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
                playing = Some(Clock::new(now, preview.video.duration, speed));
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
                Event::Window {
                    win_event: WindowEvent::FocusLost | WindowEvent::SizeChanged(..),
                    ..
                } => {
                    actions.push(Action::CancelDrag);
                }
                Event::Window { .. } => dirty = true,
                Event::MouseButtonDown {
                    mouse_btn: MouseButton::Left,
                    x,
                    y,
                    ..
                } => {
                    actions.push(Action::Press(x, y));
                }
                Event::MouseMotion { mousestate, x, .. } if mousestate.left() => {
                    actions.push(Action::Drag(x));
                }
                Event::MouseButtonUp {
                    mouse_btn: MouseButton::Left,
                    x,
                    ..
                } => {
                    actions.push(Action::Release(x));
                }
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
        let previous_speed = speed;
        let mut edited = false;
        let mut starting = false;
        for action in actions {
            if resume.is_some() && action != Action::Quit {
                continue;
            }
            let pointer_update = matches!(action, Action::Drag(_) | Action::Release(_));
            dirty |= !pointer_update || drag.is_some();
            if drag.is_some() && !pointer_update {
                if action == Action::Space {
                    continue;
                }
                drag = None;
                if action == Action::Cancel {
                    continue;
                }
            }
            match action {
                Action::Quit => {
                    if export.is_none() {
                        return Ok(());
                    }
                    status = "Export in progress. Wait for completion before quitting.".into();
                }
                Action::Zoom(steps) => zoom.update(steps, cache.time(at), cache.duration()),
                Action::SetSpeed(preset) => speed = preset,
                Action::AdjustSpeed(steps) => speed = speed.adjust(steps),
                Action::Press(x, y) if cache.len() > 0 => {
                    // A left click anywhere dismisses the selection, even outside the track.
                    selection = None;
                    let Some(timeline) = ui::Timeline::hit(
                        canvas.window().size(),
                        zoom.window,
                        cache.waveform.is_some(),
                        x,
                        y,
                    ) else {
                        continue;
                    };
                    let start = cache.at(timeline.time(x)).min(cache.len() - 1);
                    drag = Some(Drag {
                        timeline,
                        origin: x,
                        start,
                        brushing: false,
                    });
                    finished = false;
                    jog = Some(start < at);
                    at = start;
                }
                Action::Drag(x) | Action::Release(x) => {
                    let Some(d) = &mut drag else { continue };
                    if let Some(time) = d.scrub(x) {
                        finished = false;
                        if playing.take().is_some() {
                            if let Some(a) = &mut audio {
                                a.stop();
                            }
                        }
                        let target = cache.at(time);
                        if target != at {
                            jog = Some(target < at);
                            at = target;
                        }
                    }
                    if matches!(action, Action::Release(_)) {
                        selection = d.selection(at);
                        drag = None;
                    }
                }
                Action::Jump(digit) if cache.len() > 0 => {
                    let target = jump_frame(cache.len(), digit);
                    finished = false;
                    jog = Some(target < at);
                    at = target;
                }
                Action::Step(delta) | Action::Jog(delta) => {
                    if matches!(action, Action::Step(_)) && playing.take().is_some() {
                        if let Some(a) = &mut audio {
                            a.stop();
                        }
                    }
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
                        playing = Some(Clock::new(now, 0, speed));
                    }
                }
                Action::Space | Action::Mark if cache.len() > 0 => {
                    if let (Action::Space, Some(range)) = (&action, &selection) {
                        edited |= cuts.mark_selection(range);
                        status = format!("Marked F {} to F {}.", range.start, range.end);
                        continue;
                    }
                    if action == Action::Space && cuts.pending.is_none() && playing.is_some() {
                        playing = None;
                        jog = None;
                        if let Some(a) = &mut audio {
                            a.stop();
                        }
                    }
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
                playing = Some(Clock::new(Instant::now(), position, speed));
            } else {
                playing = None;
                if let Some(end) = preview.end_cursor {
                    at = end;
                    finished = true;
                } else {
                    status = "Nothing to preview. All frames are marked for removal.".into();
                }
            }
        } else if speed != previous_speed {
            if let Some(clock) = &mut playing {
                clock.change_speed(now, speed);
                if let Some(a) = &mut audio {
                    a.stop();
                }
            }
        }
        if let (Some(clock), Some(a)) = (playing, &mut audio) {
            a.play(
                &mut cache,
                &preview.audio,
                clock.position(Instant::now()),
                speed,
            )?;
        }
        if drag.is_none() {
            zoom.update(0, cache.time(at), cache.duration());
        }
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
            let brush = drag.as_ref().and_then(|d| d.selection(at));
            ui::View {
                window,
                at,
                playing: playing.is_some(),
                speed,
                finished,
                keep,
                cuts: &cuts,
                selection: brush.as_ref().or(selection.as_ref()),
                status: if export.is_some() {
                    "Exporting..."
                } else if brush.is_some() {
                    "Release to select. Press Space afterward to mark the range."
                } else {
                    &status
                },
                midi: midi.is_some(),
                audio: audible,
            }
            .draw(&mut canvas, texture.as_ref(), &mut panel, &mut cache)
            .map_err(anyhow::Error::msg)?;
            updated = Instant::now();
            dirty = false;
        }
        thread::sleep(Duration::from_millis(2));
    }
}
