use crate::{wheel_action, Action, Mod};
use anyhow::{anyhow, Result};
use midir::{MidiInput, MidiInputConnection};
use std::sync::mpsc::Sender;

pub struct Steps {
    pub left: i32,
    pub right: i32,
}

impl Default for Steps {
    fn default() -> Self {
        Self { left: 10, right: 1 }
    }
}

// Some Starlight captures contain only zero-velocity release events.
// Fire on press when available, consuming the corresponding release once.
#[derive(Default)]
pub struct Decks {
    steps: Steps,
    pressed: [[bool; 3]; 2],
}

impl Decks {
    pub fn new(steps: Steps) -> Self {
        Self {
            steps,
            ..Default::default()
        }
    }

    pub fn parse(&mut self, bytes: &[u8], invert: bool, mods: Mod) -> Option<Action> {
        match *bytes {
            [deck @ (0xb1 | 0xb2), 10, value] if value != 64 && value != 0 => {
                let ticks = if value < 64 {
                    value as i32
                } else {
                    value as i32 - 128
                };
                let step = if deck == 0xb1 {
                    self.steps.left
                } else {
                    self.steps.right
                };
                Some(wheel_action(
                    if invert { -ticks } else { ticks },
                    mods,
                    step,
                ))
            }
            [status @ (0x91 | 0x92 | 0x81 | 0x82), note @ 5..=7, velocity] => {
                let button = &mut self.pressed[(status & 3) as usize - 1][(note - 5) as usize];
                let down = status >= 0x90 && velocity > 0;
                if std::mem::replace(button, down) {
                    return None;
                }
                match note {
                    6 => Some(Action::Mark),
                    7 => Some(Action::Play),
                    5 => Some(Action::Export),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

pub fn connect(tx: Sender<[u8; 3]>) -> Result<MidiInputConnection<()>> {
    let input = MidiInput::new("vedit")?;
    let port = input
        .ports()
        .into_iter()
        .find(|p| {
            let name = input.port_name(p).unwrap_or_default().to_lowercase();
            ["hercules", "djcontrol", "starlight"]
                .iter()
                .any(|s| name.contains(s))
        })
        .ok_or_else(|| anyhow!("No Starlight MIDI input found"))?;
    eprintln!("MIDI: {}", input.port_name(&port)?);
    input
        .connect(
            &port,
            "vedit",
            move |_, bytes, _| {
                if let Ok(message) = bytes.try_into() {
                    let _ = tx.send(message);
                }
            },
            (),
        )
        .map_err(|e| anyhow!("{e}"))
}

#[test]
fn deck_messages() {
    let mut decks = Decks::default();
    assert_eq!(
        decks.parse(&[0xb1, 10, 1], false, Mod::NOMOD),
        Some(Action::Jog(10))
    );
    assert_eq!(
        decks.parse(&[0xb2, 10, 126], false, Mod::NOMOD),
        Some(Action::Jog(-2))
    );
    assert_eq!(
        decks.parse(&[0xb1, 10, 127], true, Mod::NOMOD),
        Some(Action::Jog(10))
    );
    assert_eq!(
        decks.parse(&[0x92, 6, 127], false, Mod::NOMOD),
        Some(Action::Mark)
    );
    assert_eq!(decks.parse(&[0x92, 6, 0], false, Mod::NOMOD), None);
    assert_eq!(
        decks.parse(&[0x82, 6, 64], false, Mod::NOMOD),
        Some(Action::Mark)
    );
    assert_eq!(
        decks.parse(&[0x91, 5, 127], false, Mod::NOMOD),
        Some(Action::Export)
    );
}

#[test]
fn mouse_and_deck_steps_are_independent() {
    let mut decks = Decks::default();
    for scale in [1, 10, 100, 200] {
        assert_eq!(wheel_action(-1, Mod::NOMOD, scale), Action::Jog(-scale));
        assert_eq!(wheel_action(1, Mod::LCTRLMOD, scale), Action::Zoom(scale));
        assert_eq!(
            decks.parse(&[0xb1, 10, 1], false, Mod::NOMOD),
            Some(Action::Jog(10))
        );
        assert_eq!(
            decks.parse(&[0xb2, 10, 127], false, Mod::NOMOD),
            Some(Action::Jog(-1))
        );
    }
    decks.steps.left = 1;
    assert_eq!(
        decks.parse(&[0xb1, 10, 1], false, Mod::NOMOD),
        Some(Action::Jog(1))
    );
    assert_eq!(wheel_action(1, Mod::NOMOD, 100), Action::Jog(100));
}

#[test]
fn ctrl_zoom_uses_each_deck_step() {
    let mut decks = Decks::default();
    for (deck, frames) in [(0xb1, 10), (0xb2, 1)] {
        for ctrl in [Mod::LCTRLMOD, Mod::RCTRLMOD] {
            assert_eq!(
                decks.parse(&[deck, 10, 1], false, ctrl),
                Some(Action::Zoom(frames))
            );
            assert_eq!(
                decks.parse(&[deck, 10, 127], false, ctrl),
                Some(Action::Zoom(-frames))
            );
            assert_eq!(
                decks.parse(&[deck, 10, 1], true, ctrl),
                Some(Action::Zoom(-frames))
            );
            assert_eq!(
                decks.parse(&[deck, 10, 1], false, Mod::NOMOD),
                Some(Action::Jog(frames))
            );
        }
    }
}
