use crate::{
    media::Cache,
    preview::Speed,
    timeline::{Cuts, Window},
};
use font8x8::{UnicodeFonts, BASIC_FONTS};
use sdl2::{
    pixels::Color,
    rect::{Point, Rect},
    render::{ScaleMode, Texture, TextureCreator, WindowCanvas},
    video::WindowContext,
};
use std::ops::Range;

pub const WIDTH: u32 = 1024;
pub const HEIGHT: u32 = 752;
const PANEL_HEIGHT: u32 = 176;
const MARGIN: i32 = 20;
const WAVE_TOP: i32 = 36;
const TRACK_HEIGHT: u32 = 14;

const AMBER: Color = Color::RGB(255, 198, 90);
const BLUE: Color = Color::RGB(49, 143, 255);
const WHITE: Color = Color::RGB(235, 240, 245);
const MINT: Color = Color::RGB(76, 222, 184);
const CORAL: Color = Color::RGB(255, 112, 96);
const MUTED: Color = Color::RGB(157, 171, 191);

fn track_y(audio: bool) -> i32 {
    if audio {
        100
    } else {
        70
    }
}

fn text(c: &mut WindowCanvas, x: i32, y: i32, color: Color, s: &str) -> Result<(), String> {
    let mut points = vec![];
    for (i, ch) in s.chars().enumerate() {
        if let Some(glyph) = BASIC_FONTS.get(ch) {
            for (row, bits) in glyph.iter().enumerate() {
                for bit in 0..8 {
                    if bits & (1 << bit) != 0 {
                        points.push(Point::new(x + i as i32 * 9 + bit, y + row as i32));
                    }
                }
            }
        }
    }
    c.set_draw_color(color);
    c.draw_points(points.as_slice())
}

fn clock(us: u64) -> String {
    let s = us / 1000000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        s / 3600,
        s / 60 % 60,
        s % 60,
        us / 1000 % 1000
    )
}

// Draw text and waveform bars on a pixel grid, then scale the finished
// panel once so fractional scales don't leave gaps between adjacent pixels.
pub struct Panel<'a> {
    creator: &'a TextureCreator<WindowContext>,
    texture: Option<Texture<'a>>,
}

impl<'a> Panel<'a> {
    pub fn new(creator: &'a TextureCreator<WindowContext>) -> Self {
        Self {
            creator,
            texture: None,
        }
    }

    fn target(&mut self, width: u32) -> Result<&mut Texture<'a>, String> {
        // Grow in chunks so dragging the window edge can reuse the texture.
        if self
            .texture
            .as_ref()
            .is_none_or(|t| t.query().width < width)
        {
            let mut texture = self
                .creator
                .create_texture_target(None, width.next_multiple_of(256), PANEL_HEIGHT)
                .map_err(|e| e.to_string())?;
            texture.set_scale_mode(ScaleMode::Linear);
            self.texture = Some(texture);
        }
        Ok(self.texture.as_mut().unwrap())
    }
}

// Keep the controls legible on short windows and leave at least half the
// height for video. Extra width becomes additional timeline columns.
fn layout(w: u32, h: u32) -> (u32, Rect) {
    let scale = (w as f32 / WIDTH as f32).min((h as f32 / HEIGHT as f32).max(1.0));
    let columns = (w as f32 / scale).round() as u32;
    let height = ((PANEL_HEIGHT as f32 * scale).round() as u32).min(h / 2);
    (columns, Rect::new(0, (h - height) as i32, w, height))
}

// Use window coordinates for SDL mouse events. Freeze the time mapping at
// mouse-down so dragging near a zoomed edge never scrolls under the pointer.
#[derive(Clone, Copy)]
pub struct Timeline {
    bounds: Rect,
    window: Window,
}

impl Timeline {
    pub fn hit((w, h): (u32, u32), window: Window, audio: bool, x: i32, y: i32) -> Option<Self> {
        if w == 0 || h == 0 || window.span == 0 {
            return None;
        }
        let (width, panel) = layout(w, h);
        let left = (MARGIN as f64 * w as f64 / width as f64).round() as i32;
        let row = |v: i32| panel.y() + (v * panel.height() as i32 / PANEL_HEIGHT as i32);
        let track = track_y(audio);
        let top = row(if audio { WAVE_TOP } else { track });
        let bottom = row(track + TRACK_HEIGHT as i32);
        let bounds = Rect::new(left, top, w - 2 * left as u32, (bottom - top) as u32);
        bounds
            .contains_point((x, y))
            .then_some(Self { bounds, window })
    }

    pub fn time(self, x: i32) -> u64 {
        let offset = x.clamp(self.bounds.left(), self.bounds.right()) - self.bounds.left();
        self.window.start + offset as u64 * self.window.span / self.bounds.width() as u64
    }
}

fn fit_frame(width: i32, height: i32, frame_w: u32, frame_h: u32) -> Rect {
    let scale = (width as f64 / frame_w as f64).min(height as f64 / frame_h as f64);
    let w = (frame_w as f64 * scale).round() as i32;
    let h = (frame_h as f64 * scale).round() as i32;
    Rect::new((width - w) / 2, (height - h) / 2, w as u32, h as u32)
}

#[test]
fn timeline_clicks_respect_zoom_and_panel_bounds() {
    let window = Window {
        start: 250_000,
        span: 500_000,
    };
    let hit = |x, y, audio| Timeline::hit((1024, 752), window, audio, x, y);
    assert!(hit(512, 575, true).is_none());
    assert!(hit(512, 709, true).is_none());
    assert!(hit(19, 680, true).is_none());
    assert!(hit(512, 620, false).is_none());
    assert!(hit(512, 650, false).is_some());
    let track = hit(512, 680, true).unwrap();
    assert_eq!(track.time(-5), window.start);
    assert_eq!(track.time(512), 500_000);
    assert_eq!(track.time(1200), window.end());
    let wave = Timeline::hit((3840, 2160), window, true, 1920, 1840).unwrap();
    assert_eq!(wave.time(1920), 500_000);
}

#[test]
fn panel_follows_bottom_and_spans_window() {
    assert_eq!(
        layout(WIDTH, HEIGHT),
        (WIDTH, Rect::new(0, 576, WIDTH, PANEL_HEIGHT))
    );
    for (w, h) in [
        (840, 790),
        (1920, 1080),
        (3440, 1440),
        (3840, 2160),
        (1280, 250),
    ] {
        let (columns, panel) = layout(w, h);
        assert!(columns >= WIDTH);
        assert_eq!(panel.x(), 0);
        assert_eq!(panel.width(), w);
        assert_eq!(panel.bottom(), h as i32);
        assert!(panel.height() <= h / 2);
    }
    assert!(layout(2560, 1080).0 > layout(1920, 1080).0);
}

#[test]
fn preview_fits_without_cropping() {
    assert_eq!(fit_frame(2048, 576, 640, 360), Rect::new(512, 0, 1024, 576));
    assert_eq!(fit_frame(1024, 800, 640, 360), Rect::new(0, 112, 1024, 576));
    assert_eq!(fit_frame(1024, 576, 360, 640), Rect::new(350, 0, 324, 576));
}

pub struct View<'a> {
    pub window: Window,
    pub at: usize,
    pub playing: bool,
    pub speed: Speed,
    pub finished: bool,
    pub keep: bool,
    pub cuts: &'a Cuts,
    pub selection: Option<&'a Range<usize>>,
    pub status: &'a str,
    pub midi: bool,
    pub audio: bool,
}

impl View<'_> {
    pub fn draw(
        &self,
        c: &mut WindowCanvas,
        frame: Option<&Texture>,
        panel: &mut Panel,
        cache: &mut Cache,
    ) -> Result<(), String> {
        let (w, h) = c.window().drawable_size();
        if w == 0 || h == 0 {
            return Ok(());
        }
        let (width, dest) = layout(w, h);
        c.set_draw_color(Color::RGB(13, 16, 22));
        c.clear();
        if let Some(t) = frame {
            let size = t.query();
            c.copy(
                t,
                None,
                fit_frame(w as i32, dest.y(), size.width, size.height),
            )?;
        } else {
            let message = "Preparing preview...";
            text(
                c,
                (w as i32 - message.len() as i32 * 9) / 2,
                dest.y() / 2 - 4,
                MINT,
                message,
            )?;
        }
        let target = panel.target(width)?;
        let mut result = Ok(());
        c.with_texture_canvas(target, |c| {
            result = self.draw_panel(c, width as i32, cache);
        })
        .map_err(|e| e.to_string())?;
        result?;
        c.copy(target, Rect::new(0, 0, width, PANEL_HEIGHT), dest)?;
        c.present();
        Ok(())
    }

    fn draw_panel(
        &self,
        c: &mut WindowCanvas,
        width: i32,
        cache: &mut Cache,
    ) -> Result<(), String> {
        let right = width - MARGIN;
        let track_width = (right - MARGIN) as u32;
        c.set_draw_color(Color::RGB(28, 34, 45));
        c.clear();
        let loaded = cache.time(cache.len());
        let duration = cache.duration();
        let window = self.window;
        let pending = self.cuts.pending;
        let mode = if self.playing && self.speed == Speed::HOLD {
            "HOLD"
        } else if self.playing {
            "PLAY"
        } else if self.finished || (cache.done && self.at == cache.len()) {
            "END"
        } else {
            "JOG"
        };
        let header = 16;
        let cuts_x = 468 + (width - WIDTH as i32) / 2;
        text(c, MARGIN, header, MINT, mode)?;
        text(
            c,
            80,
            header,
            WHITE,
            &format!(
                "{} / {}   F {}",
                clock(cache.time(self.at)),
                clock(duration),
                self.at
            ),
        )?;
        let color = if self.keep { MINT } else { CORAL };
        let label = if self.keep { "KEEP" } else { "REMOVE" };
        if let Some(start) = pending {
            text(
                c,
                cuts_x,
                header,
                AMBER,
                &format!("{label}   START F {start}"),
            )?;
        } else {
            text(
                c,
                cuts_x,
                header,
                color,
                &format!("{label}  {}", self.cuts.marks.len()),
            )?;
        }
        text(
            c,
            right - 322,
            header,
            MINT,
            &format!("{:.2}x", self.speed.factor()),
        )?;
        text(
            c,
            right - 238,
            header,
            MUTED,
            &format!(
                "{}   {}   {}",
                if self.midi { "MIDI" } else { "KEYS" },
                if self.audio { "AUDIO" } else { "MUTE" },
                if cache.done {
                    "READY".into()
                } else {
                    format!("CACHE {}%", loaded * 100 / duration)
                }
            ),
        )?;
        let track = track_y(cache.waveform.is_some());
        if let Some(wave) = &mut cache.waveform {
            c.set_draw_color(Color::RGB(17, 22, 31));
            c.fill_rect(Rect::new(MARGIN, WAVE_TOP, track_width, 60))?;
            c.set_draw_color(Color::RGB(63, 81, 100));
            c.fill_rect(Rect::new(MARGIN, 66, track_width, 1))?;
            // Square-root scaling keeps quiet passages visible.
            let bars: Vec<_> = wave
                .visible(window, track_width as usize)
                .iter()
                .enumerate()
                .filter(|(_, p)| **p > 0)
                .map(|(i, &peak)| {
                    let h = ((peak as f32 / 32768.).sqrt() * 28.).ceil() as i32;
                    Rect::new(MARGIN + i as i32, 66 - h, 1, (2 * h + 1) as u32)
                })
                .collect();
            if !bars.is_empty() {
                c.set_draw_color(Color::RGB(111, 196, 229));
                c.fill_rects(&bars)?;
            }
        }
        let x = |idx| {
            let offset = cache
                .time(idx)
                .saturating_sub(window.start)
                .min(window.span);
            MARGIN + (offset * track_width as u64 / window.span) as i32
        };
        c.set_draw_color(Color::RGB(46, 54, 68));
        c.fill_rect(Rect::new(MARGIN, track, track_width, TRACK_HEIGHT))?;
        c.set_draw_color(Color::RGB(85, 102, 124));
        c.fill_rect(Rect::new(
            MARGIN,
            track,
            (x(cache.len()) - MARGIN).max(1) as u32,
            TRACK_HEIGHT,
        ))?;
        // Keep a blue border visible around any completed cuts in the selection.
        if let Some(r) = self.selection {
            if window.contains_range(cache.time(r.start), cache.time(r.end)) {
                let left = x(r.start);
                c.set_draw_color(BLUE);
                c.fill_rect(Rect::new(
                    left - 2,
                    track - 3,
                    (x(r.end) - left).max(1) as u32 + 4,
                    TRACK_HEIGHT + 6,
                ))?;
            }
        }
        c.set_draw_color(color);
        for r in &self.cuts.marks {
            if !window.contains_range(cache.time(r.start), cache.time(r.end)) {
                continue;
            }
            c.fill_rect(Rect::new(
                x(r.start),
                track,
                (x(r.end) - x(r.start)).max(1) as u32,
                TRACK_HEIGHT,
            ))?;
        }
        if let Some(start) = pending {
            let (a, b) = (x(start), x(self.at));
            c.set_draw_color(AMBER);
            c.fill_rect(Rect::new(
                a.min(b),
                track,
                a.abs_diff(b).max(2),
                TRACK_HEIGHT,
            ))?;
        }
        c.set_draw_color(WHITE);
        c.fill_rect(Rect::new(
            x(self.at) - 1,
            if cache.source.audio { 32 } else { track - 5 },
            3,
            if cache.source.audio { 87 } else { 24 },
        ))?;
        // At the first mark the range has no width. Draw its flag above
        // the playhead so the start is visible even before the first jog.
        if let Some(start) = pending {
            let time = cache.time(start);
            if (window.start..=window.end()).contains(&time) {
                let anchor = x(start);
                let flag = format!("IN {start}");
                let width = flag.len() as i32 * 9 + 10;
                let left = if anchor + width > right {
                    anchor - width
                } else {
                    anchor
                };
                c.set_draw_color(AMBER);
                c.fill_rect(Rect::new(anchor - 1, track - 18, 3, 36))?;
                c.fill_rect(Rect::new(left, track - 18, width as u32, 16))?;
                text(c, left + 5, track - 14, Color::RGB(17, 22, 31), &flag)?;
            }
        }
        let mark = if let Some(range) = self.selection {
            if self.cuts.marks.contains(range) {
                "LMB Clear"
            } else {
                "SPACE Mark"
            }
        } else if self.cuts.pending.is_some() {
            "SPACE End"
        } else {
            "SPACE Start"
        };
        let controls = if self.playing {
            "P Pause  1-4x  CTRL +/- 0.25x"
        } else {
            "P Play  Arrows Step  SHIFT x10"
        };
        let help = format!("{mark}  ,/. Step  {controls}");
        let edit = "R Remove  U Undo  ESC Cancel  S Save  E Export  Q Quit";
        let edit_x = right - 9 * edit.len() as i32;
        text(c, MARGIN, 133, WHITE, &help)?;
        let jump = "Numpad 0-9 Jump";
        let jump_x = (MARGIN + 9 * help.len() as i32 + edit_x - 9 * jump.len() as i32) / 2;
        if jump_x >= MARGIN + 9 * help.len() as i32 + 18 {
            text(c, jump_x, 133, WHITE, jump)?;
        }
        text(c, edit_x, 133, WHITE, edit)?;
        let label = if window.span < duration {
            format!(
                "{} - {}   0 Reset",
                clock(window.start),
                clock(window.end())
            )
        } else {
            "CTRL + Wheel  Zoom".into()
        };
        let label_x = right - 9 * label.len() as i32;
        let status: String = self
            .status
            .chars()
            .take(((label_x - MARGIN - 18) / 9) as usize)
            .collect();
        text(c, MARGIN, 157, MINT, &status)?;
        text(c, label_x, 157, MUTED, &label)
    }
}
