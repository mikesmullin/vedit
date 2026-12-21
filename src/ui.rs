use crate::{
    media::Cache,
    preview::Speed,
    timeline::{Cuts, Window},
    waveform::WIDTH,
};
use font8x8::{UnicodeFonts, BASIC_FONTS};
use sdl2::{
    pixels::Color,
    rect::{Point, Rect},
    render::{Texture, WindowCanvas},
};

pub const HEIGHT: u32 = 752;
const AMBER: Color = Color::RGB(255, 198, 90);
const WHITE: Color = Color::RGB(235, 240, 245);
const MINT: Color = Color::RGB(76, 222, 184);
const CORAL: Color = Color::RGB(255, 112, 96);
const MUTED: Color = Color::RGB(157, 171, 191);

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

pub struct View<'a> {
    pub window: Window,
    pub at: usize,
    pub playing: bool,
    pub speed: Speed,
    pub finished: bool,
    pub keep: bool,
    pub cuts: &'a Cuts,
    pub status: &'a str,
    pub midi: bool,
    pub audio: bool,
}

impl View<'_> {
    pub fn draw(
        &self,
        c: &mut WindowCanvas,
        frame: Option<&Texture>,
        cache: &Cache,
    ) -> Result<(), String> {
        c.set_draw_color(Color::RGB(13, 16, 22));
        c.clear();
        if let Some(t) = frame {
            let size = t.query();
            let scale = (1024. / size.width as f64).min(576. / size.height as f64);
            let (w, h) = (
                (size.width as f64 * scale) as u32,
                (size.height as f64 * scale) as u32,
            );
            c.copy(
                t,
                None,
                Rect::new((1024 - w as i32) / 2, (576 - h as i32) / 2, w, h),
            )?;
        } else {
            text(c, 440, 280, MINT, "Preparing preview...")?;
        }
        c.set_draw_color(Color::RGB(28, 34, 45));
        c.fill_rect(Rect::new(0, 576, 1024, HEIGHT - 576))?;
        let loaded = cache.time(cache.len());
        let duration = cache.duration();
        let window = self.window;
        let x = |idx| {
            let offset = cache
                .time(idx)
                .saturating_sub(window.start)
                .min(window.span);
            20 + (offset * WIDTH as u64 / window.span) as i32
        };
        let mode = if self.playing && self.speed == Speed::HOLD {
            "HOLD"
        } else if self.playing {
            "PLAY"
        } else if self.finished || (cache.done && self.at == cache.len()) {
            "END"
        } else {
            "JOG"
        };
        text(c, 20, 592, MINT, mode)?;
        text(
            c,
            80,
            592,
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
        if let Some(start) = self.cuts.pending {
            text(c, 468, 592, AMBER, &format!("{label}   START F {start}"))?;
        } else {
            text(
                c,
                468,
                592,
                color,
                &format!("{label}  {}", self.cuts.marks.len()),
            )?;
        }
        text(c, 682, 592, MINT, &format!("{:.2}x", self.speed.factor()))?;
        text(
            c,
            766,
            592,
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
        let track = if let Some(wave) = &cache.waveform {
            c.set_draw_color(Color::RGB(17, 22, 31));
            c.fill_rect(Rect::new(20, 612, WIDTH as u32, 60))?;
            c.set_draw_color(Color::RGB(63, 81, 100));
            c.fill_rect(Rect::new(20, 642, WIDTH as u32, 1))?;
            // Square-root scaling keeps quiet passages visible.
            let bars: Vec<_> = wave
                .visible(window)
                .iter()
                .enumerate()
                .filter(|(_, p)| **p > 0)
                .map(|(i, &peak)| {
                    let h = ((peak as f32 / 32768.).sqrt() * 28.).ceil() as i32;
                    Rect::new(20 + i as i32, 642 - h, 1, (2 * h + 1) as u32)
                })
                .collect();
            if !bars.is_empty() {
                c.set_draw_color(Color::RGB(111, 196, 229));
                c.fill_rects(&bars)?;
            }
            676
        } else {
            646
        };
        c.set_draw_color(Color::RGB(46, 54, 68));
        c.fill_rect(Rect::new(20, track, WIDTH as u32, 14))?;
        c.set_draw_color(Color::RGB(85, 102, 124));
        c.fill_rect(Rect::new(
            20,
            track,
            (x(cache.len()) - 20).max(1) as u32,
            14,
        ))?;
        c.set_draw_color(color);
        for r in &self.cuts.marks {
            if !window.contains_range(cache.time(r.start), cache.time(r.end)) {
                continue;
            }
            c.fill_rect(Rect::new(
                x(r.start),
                track,
                (x(r.end) - x(r.start)).max(1) as u32,
                14,
            ))?;
        }
        if let Some(start) = self.cuts.pending {
            let (a, b) = (x(start), x(self.at));
            c.set_draw_color(AMBER);
            c.fill_rect(Rect::new(a.min(b), track, a.abs_diff(b).max(2), 14))?;
        }
        c.set_draw_color(WHITE);
        c.fill_rect(Rect::new(
            x(self.at) - 1,
            if cache.source.audio { 608 } else { track - 5 },
            3,
            if cache.source.audio { 87 } else { 24 },
        ))?;
        // At the first mark the range has no width. Draw its flag above
        // the playhead so the start is visible even before the first jog.
        if let Some(start) = self.cuts.pending {
            let time = cache.time(start);
            if (window.start..=window.end()).contains(&time) {
                let anchor = x(start);
                let flag = format!("IN {start}");
                let width = flag.len() as i32 * 9 + 10;
                let left = if anchor + width > 1004 {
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
        let mark = if self.cuts.pending.is_some() {
            "End"
        } else {
            "Start"
        };
        let controls = if self.playing {
            "P Pause  1/2/3x  CTRL +/- 0.25x"
        } else {
            "P Play  Arrows Step  SHIFT x10"
        };
        let help = format!(
            "SPACE {mark}  ,/. Step  {controls}  R Remove  U Undo  ESC Cancel  S Save  E Export  Q Quit"
        );
        text(c, 20, 709, WHITE, &help)?;
        let status: String = self.status.chars().take(63).collect();
        text(c, 20, 733, MINT, &status)?;
        let label = if window.span < duration {
            format!(
                "{} - {}   0 Reset",
                clock(window.start),
                clock(window.end())
            )
        } else {
            "CTRL + Wheel  Zoom".into()
        };
        text(c, 1004 - 9 * label.len() as i32, 733, MUTED, &label)?;
        c.present();
        Ok(())
    }
}
