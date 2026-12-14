use crate::timeline::Cuts;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    ops::Range,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Remove,
    Keep,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    version: u32,
    source_bytes: u64,
    mode: Mode,
    pub cursor_frame: usize,
    pending_frame: Option<usize>,
    cuts: Vec<Range<usize>>,
}

pub fn path_for(source: &Path) -> PathBuf {
    let mut name = source.as_os_str().to_owned();
    name.push(".vedit.json");
    name.into()
}

impl Session {
    pub fn read(path: &Path, bytes: u64) -> Result<Option<Self>> {
        if !path.try_exists()? {
            return Ok(None);
        }
        let session: Self = serde_json::from_slice(&fs::read(path)?)?;
        ensure!(session.version == 1, "Unsupported session version");
        ensure!(
            session.source_bytes == bytes,
            "Source size changed since the session was saved"
        );
        ensure!(
            session.cuts.iter().all(|r| r.start < r.end),
            "Cut end must be after its start"
        );
        Ok(Some(session))
    }

    pub fn required_frame(&self) -> usize {
        self.cuts
            .iter()
            .map(|r| r.end)
            .max()
            .unwrap_or(0)
            .max(self.pending_frame.unwrap_or(0))
            .max(self.cursor_frame)
    }

    pub fn restore(self) -> (Cuts, usize, bool) {
        let mut cuts = Cuts::default();
        for r in self.cuts {
            cuts.mark(r.start);
            cuts.mark(r.end);
        }
        cuts.pending = self.pending_frame;
        (cuts, self.cursor_frame, matches!(self.mode, Mode::Keep))
    }

    pub fn save(path: &Path, bytes: u64, cuts: &Cuts, at: usize, keep: bool) -> Result<()> {
        let session = Self {
            version: 1,
            source_bytes: bytes,
            mode: if keep { Mode::Keep } else { Mode::Remove },
            cursor_frame: at,
            pending_frame: cuts.pending,
            cuts: cuts.marks.clone(),
        };
        // Replace only a recognized session. Write beside it for an atomic rename.
        let existing = Self::read(path, bytes)?.is_some();
        let mut tmp = NamedTempFile::new_in(path.parent().context("Missing session directory")?)?;
        serde_json::to_writer_pretty(&mut tmp, &session)?;
        writeln!(tmp)?;
        tmp.as_file().sync_all()?;
        if existing {
            tmp.persist(path)?;
        } else {
            tmp.persist_noclobber(path)?;
        }
        Ok(())
    }
}

#[test]
fn save_resume_update_and_validate() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = path_for(&dir.path().join("my clip.mp4"));
    let mut cuts = Cuts::default();
    for frame in [32, 18, 5, 10, 4] {
        cuts.mark(frame);
    }
    Session::save(&path, 100, &cuts, 12, true)?;
    assert!(Session::read(&path, 101).is_err());
    let session = Session::read(&path, 100)?.unwrap();
    assert_eq!(session.required_frame(), 32);
    let (mut restored, at, keep) = session.restore();
    assert_eq!(restored.marks, cuts.marks);
    assert_eq!(restored.pending, Some(4));
    assert!(keep);
    assert_eq!(at, 12);
    restored.undo();
    restored.undo();
    Session::save(&path, 100, &restored, 9, false)?;
    let (new, at, keep) = Session::read(&path, 100)?.unwrap().restore();
    assert_eq!(at, 9);
    assert!(!keep);
    assert_eq!(new.marks, restored.marks);
    fs::write(&path, "invalid")?;
    assert!(Session::save(&path, 100, &new, at, keep).is_err());
    assert_eq!(fs::read_to_string(path)?, "invalid");
    Ok(())
}
